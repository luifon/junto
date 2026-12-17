#!/usr/bin/env python3
"""Keeps the volumes of the Linux build runner within their limits outside CI (ADR 0905):

    volumes.py check <descriptor> <target> <target name> <target GiB> <cargo> <cargo name> <cargo GiB> <free GiB>
    volumes.py unused <prefix> <days>

`check` runs as root in the build container before its command: tools/linux/within-limits.sh opens
the top directory of the target volume on <descriptor> and runs it. The lock of the volumes is a
flock on that directory, which the command can empty but not remove; each run mounts both volumes,
so one lock covers both. `check` asks for the exclusive lock without waiting. With it, it removes
what an interrupted removal left, keeps each volume within its limit, and empties the target volume
when the disk has less than <free GiB> free. Without it, another run uses the volumes, and nothing
is measured or removed. It then takes the shared lock, and waits at most WAIT_SECONDS while another
run holds the exclusive one. With the shared lock held, the free space is read again, and the last
value that was read decides: below the level the build does not start, and when a fault cut the
readings after an emptying short and the last reading fails too, the line of the build that does not
start can name an earlier value below the level; a free space that was never read gives a warning,
and the build starts. When the build starts, its last step starts a process `sleep infinity` that
holds the shared lock on <descriptor> until the container ends; when that process cannot start, the
build does not start. A fault while the volumes are measured, trimmed or emptied, also one that this
program did not foresee, gives a warning, and the next of the three steps follows: the target
volume, the Cargo volume, the free space, then the lock.

Each volume holds the time of its last measurement and size (.junto-linux-size, at its top). A
volume is measured again when its top or a directory at most MEASURE_DEPTH levels below it is newer
than that record, which a file added, removed or renamed in it makes, or when the record is older
than MEASURE_HOURS. Cargo and rustc add or rename their output files; a file that only grows in
place, or a change deeper below without one in such a directory, is measured at the latest after
MEASURE_HOURS; a command that sets the time of the top back, as tar does when it unpacks an archive
that holds it, hides what it added at the top until the record is MEASURE_HOURS old. A record that
cannot be written, as on a full disk, gives a warning, and the check goes on with the values that it
read; a record written in part is no valid record. Above its limit, the target volume first loses
its directories of incremental compilation and is emptied when it is still above; the Cargo volume
is emptied. Each entry that goes is first renamed to a name of REMOVING, the renames are made
durable, and only then is it removed: Cargo and rustc see it complete or not at all, and the next
check removes what an interruption left. After an emptying the file system writes its state, and the
free space is read again until it reaches the level, at most SETTLE_SECONDS.

`unused` runs on the host before the image step of tools/linux/run.sh. It takes an exclusive flock
on the directory junto-linux of $XDG_STATE_HOME (default ~/.local/state), waiting at most
SWEEP_WAIT_SECONDS while another run holds it, writes the time of the last run of <prefix> to the
file <prefix> in that directory, and keeps the lock until its sweep has ended, also during its
Docker commands, so a slow Docker delays the start of every other run up to that wait. After a wait
to the limit it writes the file, gives a warning and sweeps nothing; a sweep that is at this prefix
at that moment can still remove its volumes or its images, which the next run builds again, and in
the instant of the last removal its file. The other files of the directory name the candidates. A
candidate whose last run, the newest of its file and of the creation of its volumes <other>-target
and <other>-cargo with the label junto-linux-volume=<other>, is more than <days> days old loses
these volumes; with 0 days also a run that has written its file and not yet started its build
container counts as unused. The labels are read once at the start of a sweep, and a volume is
removed by name: one without the label that takes the name of a labelled one in between is removed,
unless a container uses it. Only when no volume of these two names is left, with or without the
label, its image chain goes, and only when none of its images is left, its file goes; otherwise a
line says what stays, and the next sweep tries again. The file is read again directly before each
removal, and Docker refuses a volume that a container uses. A fault gives a warning.

Exit status of `check`: 0, the build starts; 75, it does not, after one line that gives the reason.
JUNTO_LINUX_VOLUME_WAIT_SECONDS, JUNTO_LINUX_VOLUME_SETTLE_SECONDS and JUNTO_LINUX_SWEEP_WAIT_SECONDS
shorten the waits in tests.
"""
import datetime
import fcntl
import json
import os
import shutil
import subprocess
import sys
import time

GIB = 1024 * 1024  # KiB
MEASURE_DEPTH = 3
MEASURE_HOURS = 24
RECORD = ".junto-linux-size"
REMOVING = ".junto-linux-removing-"
INCREMENTAL_DEPTH = 3
# The longest wait for the free space that a removal released.
SETTLE_SECONDS = float(os.environ.get("JUNTO_LINUX_VOLUME_SETTLE_SECONDS", "30"))
# The longest wait for the removal of another run.
WAIT_SECONDS = float(os.environ.get("JUNTO_LINUX_VOLUME_WAIT_SECONDS", "3600"))
# The longest wait for the sweep of unused prefixes of another run.
SWEEP_WAIT_SECONDS = float(os.environ.get("JUNTO_LINUX_SWEEP_WAIT_SECONDS", "60"))
NOT_STARTED = 75
VOLUME_LABEL = "junto-linux-volume"
IMAGE_LABEL = "junto-linux-image"


class NotStarted(Exception):
    """The build must not start."""


def gib(kib):
    return f"{kib / GIB:.1f} GiB"


def say(message):
    """Writes a line to standard error, so that the standard output of the container is that of its
    command."""
    print(message, file=sys.stderr, flush=True)


def warn(message):
    print(f"warning: {message}", file=sys.stderr, flush=True)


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
    if time.time() - since > MEASURE_HOURS * 3600 or os.stat(top).st_mtime > since:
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
        warn(f"{path} was not written: {error}")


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
        warn(f"the free space of the Docker volumes could not be read: {error}")
        return None


def settled(top, level):
    """The free space after a removal, or None when it was not read: btrfs states the space of
    removed files only after its next commit, so the file system writes its state, and the space is
    read again until it reaches `level`, at most SETTLE_SECONDS."""
    deadline = time.monotonic() + SETTLE_SECONDS
    free = None
    while True:
        written(top)
        reading = free_space(top)
        if reading is None:
            return free
        free = reading
        if free >= level or time.monotonic() >= deadline:
            return free
        time.sleep(1)


def locked(descriptor, kind, seconds, waiting):
    """Takes a flock; while another holds it, writes `waiting` once and waits at most `seconds`.
    False when the wait ended at its limit."""
    deadline = time.monotonic() + seconds
    announced = False
    while True:
        try:
            fcntl.flock(descriptor, kind | fcntl.LOCK_NB)
            return True
        except BlockingIOError:
            pass
        if time.monotonic() >= deadline:
            return False
        if not announced:
            say(waiting)
            announced = True
        time.sleep(0.2)


def shared(descriptor, names):
    """Takes the shared lock; while another run holds the exclusive one, waits at most WAIT_SECONDS."""
    try:
        if locked(descriptor, fcntl.LOCK_SH, WAIT_SECONDS,
                  f"Volumes {names}: waiting until the removal of another run has ended"):
            return
    except OSError as error:
        raise NotStarted(f"the lock of the volumes {names} was not taken: {error}") from error
    raise NotStarted(f"another run removed files from the volumes {names} for more than {WAIT_SECONDS:.0f} s")


def check(descriptor, target, target_name, target_limit, cargo, cargo_name, cargo_limit, level):
    names = f"{target_name} and {cargo_name}"
    level *= GIB
    free = None
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        owner = True
    except BlockingIOError:
        owner = False
        say(f"Volumes {names}: used by another run; nothing is measured or removed")
    except OSError as error:
        owner = False
        warn(f"the lock of the volumes {names} was not taken: {error}")
    if owner:
        def low():
            nonlocal free
            free = free_space(target)
            if free is not None and free < level:
                say(f"Free space of the Docker volumes: {gib(free)}, below the level of {gib(level)}; "
                    f"emptying the volume {target_name}")
                emptied(target, target_name)
                reading = settled(target, level)
                if reading is not None:
                    free = reading

        for step in (lambda: keep_within(target, target_name, target_limit * GIB, True),
                     lambda: keep_within(cargo, cargo_name, cargo_limit * GIB, False), low):
            try:
                step()
            except Exception as error:
                warn(f"the volumes {names} were not kept within their limits: {type(error).__name__}: {error}")
    shared(descriptor, names)
    reading = free_space(target)
    if reading is not None:
        free = reading
    if free is None:
        warn("the free space of the Docker volumes was never read; the build starts")
    else:
        say(f"Free space of the Docker volumes: {gib(free)}; the build needs {gib(level)}")
        if free < level:
            raise NotStarted(f"the disk of the Docker volumes has {gib(free)} free, below the level of "
                             f"{gib(level)} (JUNTO_LINUX_FREE_GIB)")
    try:
        subprocess.Popen(["sleep", "infinity"], pass_fds=(descriptor,), stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except OSError as error:
        raise NotStarted(f"the process that holds the lock of the volumes {names} did not start: {error}") from error
    return 0


def docker(*arguments):
    done = subprocess.run(["docker", *arguments], capture_output=True, text=True, timeout=300, check=False)
    return done.returncode, done.stdout, done.stderr.strip()[-300:]


def last_run(path):
    """The time of the file of the last run of a prefix, or None when there is none."""
    try:
        return os.stat(path).st_mtime
    except FileNotFoundError:
        return None


def moment(seconds):
    return datetime.datetime.fromtimestamp(seconds, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def unused(prefix, days):
    directory = os.path.join(os.environ.get("XDG_STATE_HOME") or os.path.join(os.path.expanduser("~"), ".local/state"),
                             "junto-linux")
    try:
        os.makedirs(directory, exist_ok=True)
        descriptor = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    except OSError as error:
        warn(f"the time of this run of {prefix} was not written: {error}")
        return
    try:
        swept = locked(descriptor, fcntl.LOCK_EX, SWEEP_WAIT_SECONDS,
                       "Unused prefixes: waiting until the sweep of another run has ended")
        try:
            with open(os.path.join(directory, prefix), "a", encoding="utf-8"):
                pass
            os.utime(os.path.join(directory, prefix))
        except OSError as error:
            warn(f"the time of this run of {prefix} was not written: {error}")
        if swept:
            sweep(directory, prefix, days)
        else:
            warn(f"another run swept the unused prefixes for more than {SWEEP_WAIT_SECONDS:.0f} s; "
                 f"this run sweeps nothing")
    finally:
        os.close(descriptor)


def sweep(directory, prefix, days):
    status, listing, error = docker("volume", "ls", "--format", f'{{{{.Name}}}}\t{{{{.Label "{VOLUME_LABEL}"}}}}')
    if status != 0:
        raise OSError(f"docker volume ls: exit status {status}: {error}")
    labels = dict(line.partition("\t")[::2] for line in listing.splitlines())
    for owner in sorted(os.listdir(directory)):
        file = os.path.join(directory, owner)
        stamp = last_run(file) if owner != prefix and os.path.isfile(file) else None
        if stamp is None:
            continue
        names = [f"{owner}-cargo", f"{owner}-target"]
        labelled = [name for name in names if labels.get(name) == owner]
        times = [stamp]
        if labelled:
            status, output, error = docker("volume", "inspect", "--format", "{{.Name}}\t{{.CreatedAt}}", *labelled)
            if status != 0:
                warn(f"the volumes of {owner} were not inspected: {error}")
                continue
            for line in output.splitlines():
                times.append(datetime.datetime.fromisoformat(line.partition("\t")[2].strip().replace("Z", "+00:00")).timestamp())
        if time.time() - max(times) <= days * 86400:
            continue
        since = moment(max(times))

        def still_unused(what):
            again = last_run(file)
            if again is None or time.time() - again <= days * 86400:
                say(f"Prefix {owner}: its last run changed during the look; {what}")
                return False
            return True

        left = [name for name in names if name in labels]
        for volume in labelled:
            if not still_unused(f"its volume {volume} stays"):
                break
            status, _, error = docker("volume", "rm", volume)
            if status == 0:
                left.remove(volume)
                say(f"Prefix {owner}: no run since {since}; removed its volume {volume}")
            else:
                say(f"Prefix {owner}: no run since {since}; its volume {volume} stays: {error}")
        else:
            if left:
                which = f"its volume {left[0]} is" if len(left) == 1 else f"its volumes {' and '.join(left)} are"
                say(f"Prefix {owner}: {which} left; its images and its file stay")
        if left:
            continue
        status, images, error = docker("image", "ls", "-a", "-q", "--no-trunc", "--filter", f"label={IMAGE_LABEL}={owner}")
        if status == 0 and images.split():
            if not still_unused("its images and its file stay"):
                continue
            status, _, error = docker("image", "rm", "--no-prune", *images.split())
            if status == 0:
                say(f"Prefix {owner}: removed its image chain of {len(images.split())} images")
        if status != 0:
            say(f"Prefix {owner}: some images of its chain and its file stay: {error}")
        elif still_unused("its file stays"):
            os.unlink(file)


def main(arguments):
    if arguments[:1] == ["check"] and len(arguments) == 9:
        try:
            values = [int(arguments[1]), arguments[2], arguments[3], int(arguments[4]), arguments[5], arguments[6],
                      int(arguments[7]), int(arguments[8])]
            return check(*values)
        except NotStarted as error:
            print(f"The build does not start: {error}", file=sys.stderr, flush=True)
            return NOT_STARTED
    if arguments[:1] == ["unused"] and len(arguments) == 3:
        try:
            unused(arguments[1], int(arguments[2]))
        except Exception as error:
            warn(f"the volumes of unused prefixes were not removed: {type(error).__name__}: {error}")
        return 0
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
