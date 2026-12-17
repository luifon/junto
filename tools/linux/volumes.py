#!/usr/bin/env python3
"""Keeps the volumes of the Linux build runner within their limits outside CI (ADR 0905):

    volumes.py before <prefix> <names> <image> <cpu set> <target GiB> <cargo GiB> <free GiB> <unused days>
    volumes.py after <prefix> <names> <image> <cpu set> <target GiB> <cargo GiB>

tools/linux/run.sh runs it with the build lock held: `before` after the image step and before the
build container starts, `after` when run.sh has removed the build container. The volumes of a
prefix are <prefix>-target and <prefix>-cargo. They are read and emptied in containers of the image
of the run, which mount this directory read-only and run `volumes.py inside`.

A run never removes anything from a volume that a container of another run uses. `before` first
creates the container <names>-volumes, which is never started and which run.sh removes at the end
of the run: it marks the volumes as used by this run. A container that may remove files is created
before the look at the other containers of the volumes, and starts only when there are none; a
run that finds such a container of another run waits until it has ended before its build starts.
`before` lets the build start only when the marking container exists and a successful look has
shown no container that may remove files from the volumes, its own included; a failed look, or its
own such container, is retried for RETRY_SECONDS, and one Docker command in it can take up to 5
minutes more. A failed measurement or sweep, also a fault that this program did not foresee, gives
a warning, and that look decides. Once the run ends, by a TERM, INT or HUP, which this program
notes, or because run.sh has ended (JUNTO_LINUX_RUNNER_PID), this program lets its open Docker
command end, creates no other container, removes again one whose creation was open, whatever
Docker answered, and ends; run.sh or its watcher removes the rest. Its Docker commands keep the
lock of the run.

Each volume holds the time of its last measurement and size (.junto-linux-size). A volume is
measured again when a directory at most MEASURE_DEPTH levels below its top is newer than that
record, which a file added, removed or renamed in it makes, or when the record is older than
MEASURE_HOURS. Cargo and rustc add or rename their output files; a file that only grows in place,
or a change deeper below without one in such a directory, is measured at the latest after
MEASURE_HOURS. Cargo rewrites the dep-info file of each root unit in place at every build. A
record or a stamp that cannot be written, as on a full disk, gives a warning, and the check goes on
with the values that it read; a record written in part is no valid record, and the volume is
measured again. Above
its limit, the target volume first loses its directories of incremental compilation and is emptied
when it is still above; the Cargo volume is emptied. Each entry that goes is first renamed to a
name of REMOVING, the renames are made durable, and only then is it removed: Cargo and rustc see it
complete or not at all, and the next check removes what an interruption left.

`before` also stops the build when the disk of the volumes has less than <free GiB> free after the
target volume of the prefix was emptied: the file system of the volume then writes its state, and
the free space is read again until it reaches the level, for SETTLE_SECONDS; a slow write of the
state can make that longer. It removes the
labelled volumes and the image chain of another prefix that had no run for <unused days> days. The
last run of a prefix is the newest of the stamps .junto-linux-run that each `before` writes into
its volumes and of their creation.

Exit status: 0, the run goes on; 3, the build does not start: the disk has too little free space,
a removal of another run did not end within WAIT_SECONDS, a removal could not be ruled out, or the
run ends. run.sh starts the build only at status 0 of `before`; after the command, another status
gives a warning.
"""
import datetime
import json
import os
from pathlib import Path
import shutil
import signal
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
# The longest wait for the free space that a removal released.
SETTLE_SECONDS = 30
VOLUME_LABEL = "junto-linux-volume"
ROLE_LABEL = "junto-linux-volumes"
IMAGE_LABEL = "junto-linux-image"
INSIDE = "/opt/junto-volumes"
STOP = 3
# The longest wait for the removal of another run, and for a failure of Docker or the own removal.
WAIT_SECONDS = 3600
RETRY_SECONDS = 60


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


def entries(top, depth):
    """The entries at most `depth` levels below `top`, as (entry, level)."""
    pending = [(top, 1)]
    while pending:
        directory, level = pending.pop()
        try:
            listing = list(os.scandir(directory))
        except (FileNotFoundError, NotADirectoryError):
            continue
        for entry in listing:
            yield entry, level
            if level < depth and entry.is_dir(follow_symlinks=False):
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


def durable(directory):
    descriptor = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def hide_and_remove(paths, removal):
    """Renames each path to a name of REMOVING, makes the renames durable, and only then removes
    them: an interruption leaves each path complete or gone, and leftovers() finds the rest."""
    hidden = [os.path.join(os.path.dirname(path), f"{REMOVING}{os.getpid()}-{number}") for number, path in enumerate(paths)]
    for path, name in zip(paths, hidden):
        os.rename(path, name)
    for directory in sorted({os.path.dirname(path) for path in paths}):
        durable(directory)
    for name in hidden:
        removal(name)


def empty(top, removal=remove):
    """Removes every entry at the top of `top`; Cargo never sees one of them partly removed."""
    hide_and_remove([os.path.join(top, name) for name in sorted(os.listdir(top))], removal)


def trim(top, removal=remove):
    """Removes the incremental directories <profile>/incremental and <triple>/<profile>/incremental;
    rustc never reads one that a removal cut short."""
    hide_and_remove([entry.path for entry, level in entries(top, INCREMENTAL_DEPTH)
                     if level >= 2 and entry.name == "incremental" and entry.is_dir(follow_symlinks=False)], removal)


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


def warned_write(path, write):
    """A record of this program that cannot be written, as on a full disk, gives a warning, and the
    check goes on with the values that it read."""
    try:
        write(path)
    except OSError as error:
        say(f"warning: {path} was not written: {error}")


def record(top, size):
    def write(path):
        with open(path, "w", encoding="utf-8") as file:
            json.dump({"kib": size}, file)
    warned_write(os.path.join(top, RECORD), write)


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
        say(f"Volume {name}: {gib(size)} of its limit of {gib(limit)}, as measured at {stamp}; not measured again")
    if size > limit and incremental:
        say(f"Volume {name}: above its limit of {gib(limit)}; removing its incremental directories")
        trim(top)
        size, seconds = measure(top)
        say(f"Volume {name}: {gib(size)} without its incremental directories, measured in {seconds:.1f} s")
    if size > limit:
        say(f"Volume {name}: {gib(size)}, above its limit of {gib(limit)}; emptying it")
        size = emptied(top, name)
    return size


def written(top):
    """Makes the file system of `top`, and no other, write its state."""
    subprocess.run(["sync", "-f", top], check=False)


def free_space(top):
    try:
        return free_kib(top)
    except OSError as error:
        say(f"warning: the free space of the Docker volumes could not be read: {error}")
        return None


def settled(top, level):
    """The free space after a removal: btrfs states the space of removed files only after its next
    commit, so the file system writes its state, and the space is read again until it reaches
    `level`, at most SETTLE_SECONDS."""
    deadline = time.monotonic() + SETTLE_SECONDS
    while True:
        written(top)
        free = free_space(top)
        if free is None or free >= level or time.monotonic() >= deadline:
            return free
        time.sleep(1)


def inside_check(target, target_name, cargo, cargo_name, target_limit, cargo_limit, level, allowed):
    if allowed == "yes":
        keep_within(target, target_name, int(target_limit), True)
        keep_within(cargo, cargo_name, int(cargo_limit), False)
    free = free_space(target)
    if free is not None and level != "-":
        level = int(level)
        if free < level and allowed == "yes":
            say(f"Free space of the Docker volumes: {gib(free)}, below the level of {gib(level)}; "
                f"emptying the volume {target_name}")
            emptied(target, target_name)
            free = settled(target, level)
        if free is not None:
            say(f"Free space of the Docker volumes: {gib(free)}; the build needs {gib(level)}")
    for top in (target, cargo):
        warned_write(os.path.join(top, STAMP), lambda path: Path(path).touch())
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

signals = []


def ended():
    """Whether the run ends: a signal came, after which run.sh removes the containers of the run, or
    run.sh has ended, whose watcher then removes them. No other container is then created."""
    runner = int(os.environ.get("JUNTO_LINUX_RUNNER_PID", "0"))
    return bool(signals) or runner != 0 and os.getppid() != runner


def docker(*arguments, check=True):
    """Runs a Docker command, which keeps the lock of the run until it ends."""
    if ended():
        raise Stop("run.sh has ended")
    try:
        done = subprocess.run(["docker", *arguments], capture_output=True, text=True, timeout=300, close_fds=False)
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


def create(name, *arguments):
    """Creates a container. When the run ends during the creation, the container is removed again,
    whatever Docker answered, because run.sh may have removed the names of the run before it existed."""
    done = docker("create", "--name", name, *arguments, check=False)
    if ended():
        subprocess.run(["docker", "rm", "-f", name], capture_output=True, check=False, close_fds=False)
        raise Stop("run.sh has ended")
    if done.returncode != 0:
        raise Failed(f"docker create: exit status {done.returncode}: {done.stderr.strip()[-300:]}")


def container(name, image, cpus, role, volumes, arguments, readonly=False):
    """Creates a container that runs `volumes.py inside <arguments>` and removes itself."""
    directory = str(Path(__file__).resolve().parent)
    create(name, "--rm", "--network", "none", "--user", "0", "--cpuset-cpus", cpus,
           "--cpus", "1", "--memory", "256m", "--memory-swap", "256m", "--label", f"{ROLE_LABEL}={role}",
           *mounts(volumes, readonly), "--mount", f"type=bind,src={directory},dst={INSIDE},readonly",
           image, "python3", f"{INSIDE}/volumes.py", "inside", *arguments)


def start(name):
    """Starts a created container, prints its lines, and returns the result of its last line."""
    try:
        process = subprocess.Popen(["docker", "start", "-a", name], stdout=subprocess.PIPE, text=True, close_fds=False)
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
        raise Failed(f"the container {name} ended with status {process.returncode}")
    return result


def check(prefix, names, image, cpus, target_limit, cargo_limit, level):
    """Measures and keeps the volumes of the prefix, when no other run uses them."""
    target, cargo = f"{prefix}-target", f"{prefix}-cargo"
    work = f"{names}-volumes-check"
    volumes = [(target, "/v/target"), (cargo, "/v/cargo")]
    arguments = ["check", "/v/target", target, "/v/cargo", cargo, str(target_limit * GIB), str(cargo_limit * GIB),
                 "-" if level is None else str(level * GIB)]
    container(work, image, cpus, "remove", volumes, [*arguments, "yes"])
    try:
        others = [name for name in users([target, cargo]) if name not in {f"{names}-volumes", work}]
        if others:
            docker("rm", "-f", work, check=False)
            say(f"Volumes {target} and {cargo}: used by {', '.join(others)}; nothing is measured or removed")
            container(work, image, cpus, "read", volumes, [*arguments, "no"])
        return start(work)
    except Exception:
        docker("rm", "-f", work, check=False)
        raise


def wait_for_removals(prefix, work):
    """Returns when a look shows no container that may remove files from the volumes, the own `work`
    included. A failed look, or the own container, is retried for RETRY_SECONDS; a container of
    another run is waited for, at most WAIT_SECONDS."""
    volumes = [f"{prefix}-target", f"{prefix}-cargo"]
    announced, began, retried = False, time.monotonic(), None
    while True:
        try:
            removing = users(volumes, f"{ROLE_LABEL}=remove")
            problem = f"{work} may still remove files from the volumes of {prefix}" if work in removing else None
        except Failed as error:
            removing, problem = None, f"the containers of the volumes of {prefix} were not listed: {error}"
        if removing == []:
            return
        now = time.monotonic()
        if problem:
            retried = retried or now
            if now - retried > RETRY_SECONDS:
                raise Stop(f"The build does not start: {problem}")
        else:
            retried = None
            if now - began > WAIT_SECONDS:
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


def warned(action, failure):
    """Runs `action`. Any fault but Stop, also one that this program did not foresee, gives a
    warning; the look at the removals that follows decides whether the build starts."""
    try:
        return action()
    except Stop:
        raise
    except Exception as error:
        print(f"warning: {failure}: {error}", file=sys.stderr, flush=True)
        return None


def before(prefix, names, image, cpus, target_limit, cargo_limit, level, days):
    holder, work = f"{names}-volumes", f"{names}-volumes-check"
    target, cargo = f"{prefix}-target", f"{prefix}-cargo"
    try:
        create(holder, "--network", "none", "--label", f"{ROLE_LABEL}=hold",
               *mounts([(target, "/v/target"), (cargo, "/v/cargo")]), image, "true")
    except Failed as error:
        raise Stop(f"The build does not start: the container {holder}, which marks the volumes as used, "
                   f"was not created: {error}") from error
    wait_for_removals(prefix, work)
    warned(lambda: sweep(prefix, names, image, cpus, days), "the volumes of unused prefixes were not examined")
    result = warned(lambda: check(prefix, names, image, cpus, target_limit, cargo_limit, level),
                    "the volumes were not checked")
    wait_for_removals(prefix, work)
    free = (result or {}).get("free")
    if free is None:
        print("warning: the free space of the Docker volumes could not be read; the build starts",
              file=sys.stderr, flush=True)
    elif free < level * GIB:
        print(f"The build does not start: the disk of the Docker volumes has {gib(free)} free, "
              f"below the level of {level} GiB (JUNTO_LINUX_FREE_GIB)", file=sys.stderr, flush=True)
        return STOP
    return 0


def after(prefix, names, image, cpus, target_limit, cargo_limit):
    check(prefix, names, image, cpus, target_limit, cargo_limit, None)
    return 0


def main(arguments):
    if arguments[:1] in (["before"], ["after"]):
        # A signal ends the run: the open Docker command ends, and the program then ends.
        for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(number, lambda received, _: signals.append(received))
    try:
        if arguments[:1] == ["inside"] and arguments[1:2] == ["check"] and len(arguments) == 10:
            return inside_check(*arguments[2:])
        if arguments[:2] == ["inside", "stamps"]:
            return inside_stamps(*arguments[2:])
        if arguments[:1] == ["before"] and len(arguments) == 9:
            return before(*arguments[1:5], *(int(value, 10) for value in arguments[5:9]))
        if arguments[:1] == ["after"] and len(arguments) == 7:
            return after(*arguments[1:5], int(arguments[5], 10), int(arguments[6], 10))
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
