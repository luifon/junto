#!/usr/bin/env python3
"""Keeps the volumes of the Linux build runner within their limits outside CI (ADR 0905):

    volumes.py before <prefix> <names> <image> <cpu set> <target GiB> <cargo GiB> <free GiB> <unused days>
    volumes.py after <prefix> <names> <image> <cpu set> <target GiB> <cargo GiB> <build container>

tools/linux/run.sh runs it with the build lock held: `before` after the image step and before the
build container starts, `after` when the build container has ended. The volumes of a prefix are
<prefix>-target and <prefix>-cargo. They are read and emptied in containers of the image of the
run, which mount this directory read-only and run `volumes.py inside`.

A run never removes anything from a volume that a container of another run uses. `before` first
creates the container <names>-volumes, which is never started and which run.sh removes at the end
of the run: it marks the volumes as used by this run. A container that may remove files is created
before the look at the other containers of the volumes, and starts only when there are none; a
run that finds such a container of another run waits until it has ended before its build starts.

Each volume holds the time of its last measurement and size (.junto-linux-size). A volume is
measured again when a directory at most MEASURE_DEPTH levels below its top is newer than that
record, which a file added, removed or renamed in it makes, or when the record is older than
MEASURE_HOURS. Cargo and rustc add or rename their output files; a file that only grows in place,
or a change deeper below without one in such a directory, is measured at the latest after
MEASURE_HOURS. Cargo rewrites the dep-info file of each root unit in place at every build. Above its limit, the target volume first
loses its directories of incremental compilation and is emptied when it is still above; the
Cargo volume is emptied. Emptying removes the records of Cargo that a later build trusts first:
the fingerprints of the target directory and the markers of extracted and installed packages.

`before` also stops the build when the disk of the volumes has less than <free GiB> free after the
target volume of the prefix was emptied, and removes the labelled volumes and the image chain of
another prefix that had no run for <unused days> days. The last run of a prefix is the newest of
the stamps .junto-linux-run that each `before` writes into its volumes and of their creation.

Exit status: 0, the run goes on; 3, the build does not start: the disk has too little free space,
or a removal of another run did not end within WAIT_SECONDS; another status, the check failed and
the run goes on.
"""
import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

GIB = 1024 * 1024  # KiB
MEASURE_DEPTH = 3
MEASURE_HOURS = 24
RECORD = ".junto-linux-size"
STAMP = ".junto-linux-run"
REMOVING = ".junto-linux-removing-"
INCREMENTAL_DEPTH = 3
# Removed before anything else when a volume is emptied: with them gone, Cargo builds again what
# a removal cut short, and unpacks or installs again a package whose files it took.
MARKERS = {".fingerprint", ".cargo-ok", ".crates.toml", ".crates2.json"}
MARKER_DEPTH = 4
VOLUME_LABEL = "junto-linux-volume"
ROLE_LABEL = "junto-linux-volumes"
IMAGE_LABEL = "junto-linux-image"
INSIDE = "/opt/junto-volumes"
STOP = 3
# The longest wait for the removal of another run.
WAIT_SECONDS = 3600


class Failed(Exception):
    pass


class Stop(Exception):
    """The build must not start."""


def gib(kib):
    return f"{kib / GIB:.1f} GiB"


def say(message):
    print(message, flush=True)


# The part that runs in a container on the volumes.

def free_kib(path):
    status = os.statvfs(path)
    return status.f_bavail * status.f_frsize // 1024


def size_kib(top):
    """The sum of the sizes of the files below a directory, a file with several names once."""
    seen = set()
    total = 0
    directories = [top]
    while directories:
        try:
            entries = os.scandir(directories.pop())
        except FileNotFoundError:
            continue
        with entries:
            for entry in entries:
                try:
                    if entry.is_dir(follow_symlinks=False):
                        directories.append(entry.path)
                        continue
                    status = entry.stat(follow_symlinks=False)
                except FileNotFoundError:
                    continue
                if status.st_nlink > 1:
                    if (status.st_dev, status.st_ino) in seen:
                        continue
                    seen.add((status.st_dev, status.st_ino))
                total += status.st_size
    return total // 1024


def entries(top, depth, prune=()):
    """The entries at most `depth` levels below `top`, as (entry, level); a directory whose name is
    in `prune` is listed and not entered."""
    pending = [(top, 1)]
    while pending:
        directory, level = pending.pop()
        try:
            listing = list(os.scandir(directory))
        except (FileNotFoundError, NotADirectoryError):
            continue
        for entry in listing:
            yield entry, level
            if level < depth and entry.name not in prune and entry.is_dir(follow_symlinks=False):
                pending.append((entry.path, level + 1))


def remove(path):
    def missing(function, failed, error):
        if not isinstance(error, FileNotFoundError):
            raise error

    if os.path.isdir(path) and not os.path.islink(path):
        if sys.version_info >= (3, 12):
            shutil.rmtree(path, onexc=missing)
        else:
            shutil.rmtree(path, onerror=lambda function, failed, info: missing(function, failed, info[1]))
    else:
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass


def empty(top, removal=remove):
    """Removes every file below `top`, the markers of MARKERS first."""
    markers = [entry.path for entry, _ in entries(top, MARKER_DEPTH, MARKERS) if entry.name in MARKERS]
    for path in markers:
        removal(path)
    for entry in sorted(os.listdir(top)):
        removal(os.path.join(top, entry))


def trim(top, removal=remove):
    """Removes the incremental directories <profile>/incremental and <triple>/<profile>/incremental;
    each is first renamed, so that rustc never reads one that a removal cut short."""
    found = [entry.path for entry, level in entries(top, INCREMENTAL_DEPTH)
             if level >= 2 and entry.name == "incremental" and entry.is_dir(follow_symlinks=False)]
    hidden = [os.path.join(os.path.dirname(path), f"{REMOVING}{os.getpid()}-{number}") for number, path in enumerate(found)]
    for path, name in zip(found, hidden):
        os.rename(path, name)
    for name in hidden:
        removal(name)


def leftovers(top):
    return [entry.path for entry, _ in entries(top, INCREMENTAL_DEPTH) if entry.name.startswith(REMOVING)]


def recorded(top):
    """The size of the last measurement, or None when the volume must be measured."""
    record = os.path.join(top, RECORD)
    try:
        since = os.stat(record).st_mtime
        with open(record, encoding="utf-8") as file:
            size = int(json.load(file)["kib"])
    except (OSError, ValueError, KeyError, TypeError):
        return None, None
    if time.time() - since > MEASURE_HOURS * 3600:
        return None, since
    for entry, _ in entries(top, MEASURE_DEPTH):
        try:
            if entry.is_dir(follow_symlinks=False) and entry.stat(follow_symlinks=False).st_mtime > since:
                return None, since
        except FileNotFoundError:
            continue
    return size, since


def record(top, size):
    with open(os.path.join(top, RECORD), "w", encoding="utf-8") as file:
        json.dump({"kib": size}, file)


def measure(top):
    began = time.monotonic()
    size = size_kib(top)
    record(top, size)
    return size, time.monotonic() - began


def emptied(top, name):
    began = time.monotonic()
    empty(top)
    size, _ = measure(top)
    say(f"Volume {name}: emptied in {time.monotonic() - began:.1f} s, {gib(size)} left")
    return size


def keep_within(top, name, limit, incremental):
    for path in leftovers(top):
        say(f"Volume {name}: removing {os.path.relpath(path, top)}, left by an interrupted removal")
        remove(path)
    size, since = recorded(top)
    if size is None:
        size, seconds = measure(top)
        say(f"Volume {name}: {gib(size)} of its limit of {gib(limit)}, measured in {seconds:.1f} s")
    else:
        stamp = datetime.datetime.fromtimestamp(since, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        say(f"Volume {name}: {gib(size)} of its limit of {gib(limit)}, as measured at {stamp}; no new output since")
    if size > limit and incremental:
        say(f"Volume {name}: above its limit of {gib(limit)}; removing its incremental directories")
        trim(top)
        size, seconds = measure(top)
        say(f"Volume {name}: {gib(size)} without its incremental directories, measured in {seconds:.1f} s")
    if size > limit:
        say(f"Volume {name}: {gib(size)}, above its limit of {gib(limit)}; emptying it")
        size = emptied(top, name)
    return size


def inside_check(target, target_name, cargo, cargo_name, target_limit, cargo_limit, level, allowed):
    target_limit, cargo_limit = int(target_limit), int(cargo_limit)
    target_size = 0
    if allowed == "yes":
        target_size = keep_within(target, target_name, target_limit, True)
        keep_within(cargo, cargo_name, cargo_limit, False)
    free = None
    try:
        free = free_kib(target)
    except OSError as error:
        say(f"warning: the free space of the Docker volumes could not be read: {error}")
    if free is not None and level != "-":
        level = int(level)
        if free < level and allowed == "yes":
            say(f"Free space of the Docker volumes: {gib(free)}, below the level of {gib(level)}; "
                f"emptying the volume {target_name}")
            left = emptied(target, target_name)
            # A file system can state the space of removed files as free only some time later.
            free = max(free_kib(target), free + target_size - left)
        say(f"Free space of the Docker volumes: {gib(free)}; the build needs {gib(level)}")
    for top in (target, cargo):
        Path(top, STAMP).touch()
    print("result " + json.dumps({"free": free}), flush=True)
    return 0


def inside_stamps(*tops):
    stamps = []
    for top in tops:
        try:
            stamps.append(os.stat(os.path.join(top, STAMP)).st_mtime)
        except OSError:
            stamps.append(None)
    print("result " + json.dumps({"now": time.time(), "stamps": stamps}), flush=True)
    return 0


# The part that runs on the host and calls Docker.

def docker(*arguments, check=True):
    try:
        done = subprocess.run(["docker", *arguments], capture_output=True, text=True, timeout=300)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Failed(f"docker {arguments[0]}: {error}") from error
    if check and done.returncode != 0:
        raise Failed(f"docker {' '.join(arguments[:2])}: exit status {done.returncode}: {done.stderr.strip()[-300:]}")
    return done


def users(volumes, *labels):
    filters = [argument for volume in volumes for argument in ("--filter", f"volume={volume}")]
    filters += [argument for label in labels for argument in ("--filter", f"label={label}")]
    output = docker("ps", "-a", *filters, "--format", "{{.Names}}").stdout
    return sorted(set(output.split()))


def mounts(volumes, readonly=False):
    return [argument for volume, destination in volumes
            for argument in ("--mount", f"type=volume,src={volume},dst={destination}" + (",readonly" if readonly else ""))]


def container(name, image, cpus, role, volumes, arguments, readonly=False):
    """Creates a container that runs `volumes.py inside <arguments>` and removes itself."""
    directory = str(Path(__file__).resolve().parent)
    docker("create", "--rm", "--name", name, "--network", "none", "--user", "0", "--cpuset-cpus", cpus,
           "--cpus", "1", "--memory", "256m", "--memory-swap", "256m", "--label", f"{ROLE_LABEL}={role}",
           *mounts(volumes, readonly), "--mount", f"type=bind,src={directory},dst={INSIDE},readonly",
           image, "python3", f"{INSIDE}/volumes.py", "inside", *arguments)


def start(name):
    """Starts a created container, prints its lines, and returns the result of its last line."""
    try:
        process = subprocess.Popen(["docker", "start", "-a", name], stdout=subprocess.PIPE, text=True)
    except OSError as error:
        raise Failed(f"docker start: {error}") from error
    result = None
    with process.stdout:
        for line in process.stdout:
            if line.startswith("result "):
                result = json.loads(line[len("result "):])
            else:
                say(line.rstrip("\n"))
    if process.wait() != 0 or result is None:
        docker("rm", "-f", name, check=False)
        raise Failed(f"the container {name} ended with status {process.returncode}")
    return result


def check(prefix, names, image, cpus, target_limit, cargo_limit, level, own):
    """Measures and keeps the volumes of the prefix, when no other run uses them."""
    target, cargo = f"{prefix}-target", f"{prefix}-cargo"
    work = f"{names}-volumes-check"
    volumes = [(target, "/v/target"), (cargo, "/v/cargo")]
    arguments = ["check", "/v/target", target, "/v/cargo", cargo, str(target_limit * GIB), str(cargo_limit * GIB),
                 "-" if level is None else str(level * GIB)]
    container(work, image, cpus, "remove", volumes, [*arguments, "yes"])
    others = [name for name in users([target, cargo]) if name not in {*own, work}]
    if others:
        docker("rm", "-f", work, check=False)
        say(f"Volumes {target} and {cargo}: used by {', '.join(others)}; nothing is measured or removed")
        container(work, image, cpus, "read", volumes, [*arguments, "no"])
    return start(work)


def wait_for_removals(prefix, own):
    """Waits while a container of another run may remove files from the volumes."""
    volumes = [f"{prefix}-target", f"{prefix}-cargo"]
    announced = False
    deadline = time.monotonic() + WAIT_SECONDS
    while True:
        removing = [name for name in users(volumes, f"{ROLE_LABEL}=remove") if name not in own]
        if not removing:
            return
        if time.monotonic() > deadline:
            raise Stop(f"The build does not start: {', '.join(removing)} still removes files from the volumes of {prefix}")
        if not announced:
            say(f"Volumes of {prefix}: waiting until {', '.join(removing)} of another run has ended")
            announced = True
        time.sleep(1)


def created_at(text):
    text = text.strip().replace("Z", "+00:00")
    return datetime.datetime.fromisoformat(text).timestamp()


def sweep(prefix, names, image, cpus, days):
    """Removes the labelled volumes and the image chain of each other prefix without a run for `days` days."""
    listing = docker("volume", "ls", "--filter", f"label={VOLUME_LABEL}",
                     "--format", f'{{{{.Name}}}}\t{{{{.Label "{VOLUME_LABEL}"}}}}').stdout
    prefixes = {}
    for line in listing.splitlines():
        volume, _, owner = line.partition("\t")
        if volume and owner and owner != prefix:
            prefixes.setdefault(owner, []).append(volume)
    candidates = {}
    for owner, volumes in sorted(prefixes.items()):
        using = users(volumes)
        if using:
            say(f"Prefix {owner}: its volumes are used by {', '.join(using)}; kept")
        else:
            candidates[owner] = sorted(volumes)
    if not candidates:
        return
    every = [volume for volumes in candidates.values() for volume in volumes]
    reader = f"{names}-volumes-read"
    container(reader, image, cpus, "read", [(volume, f"/o/{volume}") for volume in every],
              ["stamps", *[f"/o/{volume}" for volume in every]], readonly=True)
    read = start(reader)
    creation = {}
    for line in docker("volume", "inspect", "--format", "{{.Name}}\t{{.CreatedAt}}", *every).stdout.splitlines():
        volume, _, when = line.partition("\t")
        creation[volume] = created_at(when)
    stamps = dict(zip(every, read["stamps"]))
    for owner, volumes in sorted(candidates.items()):
        times = [creation[volume] for volume in volumes if volume in creation]
        times += [stamps[volume] for volume in volumes if stamps.get(volume)]
        if not times:
            continue
        last = max(times)
        if read["now"] - last <= days * 86400:
            continue
        since = datetime.datetime.fromtimestamp(last, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        removed = True
        for volume in volumes:
            done = docker("volume", "rm", volume, check=False)
            if done.returncode == 0:
                say(f"Prefix {owner}: no run since {since}; removed its volume {volume}")
            else:
                removed = False
                say(f"Prefix {owner}: no run since {since}; its volume {volume} stays: {done.stderr.strip()[-200:]}")
        if not removed:
            continue
        images = docker("image", "ls", "-a", "-q", "--no-trunc", "--filter", f"label={IMAGE_LABEL}={owner}").stdout.split()
        if images:
            done = docker("image", "rm", "--no-prune", *images, check=False)
            if done.returncode == 0:
                say(f"Prefix {owner}: removed its image chain of {len(images)} images")
            else:
                say(f"Prefix {owner}: some images of its chain stay: {done.stderr.strip()[-200:]}")


def before(prefix, names, image, cpus, target_limit, cargo_limit, level, days):
    holder = f"{names}-volumes"
    target, cargo = f"{prefix}-target", f"{prefix}-cargo"
    docker("create", "--name", holder, "--network", "none", "--label", f"{ROLE_LABEL}=hold",
           *mounts([(target, "/v/target"), (cargo, "/v/cargo")]), image, "true")
    wait_for_removals(prefix, {holder})
    try:
        sweep(prefix, names, image, cpus, days)
    except Failed as error:
        print(f"warning: the volumes of unused prefixes were not examined: {error}", file=sys.stderr, flush=True)
    result = check(prefix, names, image, cpus, target_limit, cargo_limit, level, {holder})
    free = result.get("free")
    if free is None:
        print("warning: the free space of the Docker volumes could not be read; the build starts",
              file=sys.stderr, flush=True)
    elif free < level * GIB:
        print(f"The build does not start: the disk of the Docker volumes has {gib(free)} free, "
              f"below the level of {level} GiB (JUNTO_LINUX_FREE_GIB)", file=sys.stderr, flush=True)
        return STOP
    return 0


def after(prefix, names, image, cpus, target_limit, cargo_limit, build):
    check(prefix, names, image, cpus, target_limit, cargo_limit, None, {f"{names}-volumes", build})
    return 0


def main(arguments):
    try:
        if arguments[:1] == ["inside"] and arguments[1:2] == ["check"] and len(arguments) == 10:
            return inside_check(*arguments[2:])
        if arguments[:2] == ["inside", "stamps"]:
            return inside_stamps(*arguments[2:])
        if arguments[:1] == ["before"] and len(arguments) == 9:
            return before(*arguments[1:5], *(int(value, 10) for value in arguments[5:9]))
        if arguments[:1] == ["after"] and len(arguments) == 8:
            return after(*arguments[1:5], int(arguments[5], 10), int(arguments[6], 10), arguments[7])
    except Stop as error:
        print(error, file=sys.stderr, flush=True)
        return STOP
    except Failed as error:
        print(f"volumes.py: {error}", file=sys.stderr, flush=True)
        return 1
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
