#!/usr/bin/env python3
"""Tests of the limits of the volumes of tools/linux/run.sh (tools/linux/volumes.py), with a
stand-in for docker and without a container engine."""
import contextlib
import fcntl
import io
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import image_inputs  # noqa: E402
import volumes  # noqa: E402

TOOLS = Path(__file__).resolve().parent.parent
GIB = 1024 * 1024
DAY = 86400

# The stand-in for docker. It keeps its containers, volumes and images in FAKE_ROOT/state.json and
# each volume in the directory FAKE_ROOT/volumes/<name>, and writes each command as a JSON list to
# FAKE_ROOT/commands. A started container of volumes.py runs that program on the host, with the
# paths of its mounts replaced by those directories; the free space of its disk is FAKE_DISK_GIB
# less the files of every volume, or an error when FAKE_DISK_GIB is "unreadable". `docker ps`
# without -a lists the running containers only. FAKE_FAILED_CREATES and FAKE_FAILED_RMS name
# containers whose creation or removal fails, FAKE_FAILED_PS numbers the looks that fail, and
# FAKE_INSPECT_FAILS makes every look at one name fail. One command changes the state at a time,
# and a new state replaces the file by a rename. FAKE_HOLD (<command>:<name>) holds the first such
# request: the daemon, a process of its own, does it FAKE_HOLD_SECONDS later, also when its client
# has ended, and the client then answers FAKE_HOLD_STATUS; the marker "held" shows that it is open,
# "finished" that the daemon did it.
DOCKER = r'''#!/usr/bin/env python3
import fcntl, json, os, subprocess, sys, time
from pathlib import Path
root = Path(os.environ["FAKE_ROOT"])
arguments = sys.argv[1:]
command = arguments[0]
state_path = root / "state.json"
def log(entry):
    with open(root / "commands", "a") as file:
        file.write(json.dumps(entry) + "\n")
def locked():
    global lock, state
    lock = open(root / "state.lock", "a")
    fcntl.flock(lock, fcntl.LOCK_EX)
    state = json.loads(state_path.read_text())
    state.setdefault("networks", [])
def save():
    temporary = root / f"state.json.{os.getpid()}"
    temporary.write_text(json.dumps(state))
    os.replace(temporary, state_path)
def request(name, action):
    holding, held, finished = root / "holding", root / "held", root / "finished"
    if os.environ.get("FAKE_HOLD") != f"{command}:{name}" or holding.exists():
        action()
        return
    holding.touch()
    lock.close()
    if os.fork() == 0:
        os.setsid()
        held.touch()
        null = os.open(os.devnull, os.O_RDWR)
        for descriptor in (0, 1, 2):
            os.dup2(null, descriptor)
        os.closerange(3, os.sysconf("SC_OPEN_MAX"))
        time.sleep(float(os.environ.get("FAKE_HOLD_SECONDS", "1")))
        locked()
        action()
        log(["finished", command, name])
        finished.touch()
        os._exit(0)
    while not finished.exists():
        time.sleep(0.05)
    if int(os.environ.get("FAKE_HOLD_STATUS", "0")):
        sys.exit(int(os.environ["FAKE_HOLD_STATUS"]))
    locked()
log(arguments)
locked()
def volume(name, labels=None):
    if name not in state["volumes"]:
        state["volumes"][name] = {"labels": labels or {}, "created": time.strftime("%Y-%m-%dT%H:%M:%S+00:00", time.gmtime())}
        (root / "volumes" / name).mkdir(parents=True, exist_ok=True)
def counter(name):
    state["counters"][name] = state["counters"].get(name, 0) + 1
    if f"{name}:{state['counters'][name]}" == os.environ.get("FAKE_APPEARS_ON"):
        container, _, mounted = os.environ["FAKE_APPEARS"].partition("=")
        state["containers"][container] = {"volumes": [mounted], "mounts": {}, "labels": {}, "command": [], "rm": False,
                                          "running": False}
    save()
    return state["counters"][name]
def options(rest):
    parsed = {"labels": {}, "mounts": [], "rm": False}
    while rest and rest[0].startswith("-"):
        option = rest.pop(0)
        if option in ("--rm", "-d"):
            parsed["rm"] = parsed["rm"] or option == "--rm"
        elif option == "--label":
            key, _, value = rest.pop(0).partition("=")
            parsed["labels"][key] = value
        elif option == "--mount":
            fields = dict(field.partition("=")[::2] for field in rest.pop(0).split(",") if "=" in field)
            parsed["mounts"].append(fields)
        elif option == "--name":
            parsed["name"] = rest.pop(0)
        elif option == "-e":
            rest.pop(0)
        else:
            rest.pop(0)
    parsed["image"], parsed["command"] = rest[0], rest[1:]
    return parsed
def new_container(parsed):
    for mount in parsed["mounts"]:
        if mount.get("type") == "volume":
            volume(mount["src"])
    state["containers"][parsed["name"]] = {
        "volumes": [mount["src"] for mount in parsed["mounts"] if mount.get("type") == "volume"],
        "mounts": {mount["dst"]: (str(root / "volumes" / mount["src"]) if mount.get("type") == "volume" else mount["src"])
                   for mount in parsed["mounts"]},
        "labels": parsed["labels"], "command": parsed["command"], "rm": parsed["rm"], "running": False}
def blocked(name, marker):
    # A container that runs until it is removed, at most 30 seconds.
    lock.close()
    (root / marker).touch()
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and name in json.loads(state_path.read_text())["containers"]:
        time.sleep(0.1)
    sys.exit(137)
if command == "info":
    print(16)
elif command == "network":
    if arguments[1] == "inspect":
        sys.exit(0 if arguments[2] in state["networks"] and not os.environ.get("FAKE_INSPECT_FAILS") else 1)
    if arguments[1] == "create":
        if arguments[2] in state["networks"]:
            print(f"Error response from daemon: network with name {arguments[2]} already exists", file=sys.stderr)
            sys.exit(1)
        state["networks"].append(arguments[2])
    elif arguments[1] == "rm" and arguments[2] in state["networks"]:
        state["networks"].remove(arguments[2])
    save()
elif command == "image" and arguments[1] == "inspect":
    print("" if "{{.Parent}}" in arguments else "sha256:new" if "{{.Id}}" in arguments else os.environ["IMAGE_INPUTS"])
elif command == "container" and arguments[1] == "inspect":
    sys.exit(0 if arguments[2] in state["containers"] and not os.environ.get("FAKE_INSPECT_FAILS") else 1)
elif command == "volume" and arguments[1] == "create":
    labels = {}
    rest = arguments[2:]
    while rest[0] == "--label":
        key, _, value = rest[1].partition("=")
        labels[key] = value
        rest = rest[2:]
    volume(rest[0], labels)
    save()
elif command == "volume" and arguments[1] == "ls":
    key = arguments[arguments.index("--filter") + 1].split("=", 1)[1]
    for name, data in state["volumes"].items():
        if key in data["labels"]:
            print(f"{name}\t{data['labels'][key]}")
elif command == "volume" and arguments[1] == "inspect":
    for name in arguments[4:]:
        if name not in state["volumes"]:
            print(f"no such volume: {name}", file=sys.stderr)
            sys.exit(1)
        print(f"{name}\t{state['volumes'][name]['created']}")
elif command == "volume" and arguments[1] == "rm":
    name = arguments[2]
    using = [container for container, data in state["containers"].items() if name in data["volumes"]]
    if using:
        print(f"Error response from daemon: remove {name}: volume is in use - [{using[0]}]", file=sys.stderr)
        sys.exit(1)
    del state["volumes"][name]
    subprocess.run(["rm", "-rf", str(root / "volumes" / name)], check=True)
    save()
elif command == "ps":
    number = counter("ps")
    if str(number) in os.environ.get("FAKE_FAILED_PS", "").split(","):
        print("Cannot connect to the Docker daemon", file=sys.stderr)
        sys.exit(1)
    vanishing = os.environ.get("FAKE_VANISHES")
    if vanishing and number >= int(os.environ["FAKE_VANISHES_AT"]) and vanishing in state["containers"]:
        state["containers"].pop(vanishing)
        save()
        with open(root / "commands", "a") as log:
            log.write(json.dumps(["vanished", vanishing]) + "\n")
    every, wanted, labels = False, [], []
    rest = arguments[1:]
    while rest:
        option = rest.pop(0)
        if option in ("-a", "--all"):
            every = True
        elif option == "--filter":
            key, _, value = rest.pop(0).partition("=")
            (wanted if key == "volume" else labels).append(value)
        elif option == "--format":
            rest.pop(0)
    for name, data in state["containers"].items():
        if (every or data["running"]) and any(volume in data["volumes"] for volume in wanted) and all(
                data["labels"].get(label.partition("=")[0]) == label.partition("=")[2] for label in labels):
            print(name)
elif command == "create":
    parsed = options(arguments[1:])
    if parsed["name"] in os.environ.get("FAKE_FAILED_CREATES", "").split(","):
        sys.exit(1)
    if parsed["name"] in state["containers"]:
        print(f"Conflict. The container name {parsed['name']} is already in use", file=sys.stderr)
        sys.exit(1)
    request(parsed["name"], lambda: (new_container(parsed), save()))
elif command == "start":
    name = arguments[-1]
    data = state["containers"][name]
    number = counter("start")
    if str(number) in os.environ.get("FAKE_FAILED_STARTS", "").split(","):
        sys.exit(125)
    data["running"] = True
    save()
    lock.close()
    if str(number) in os.environ.get("FAKE_SLOW_STARTS", "").split(","):
        blocked(name, "slow-start")
    def host(argument):
        for destination in sorted(data["mounts"], key=len, reverse=True):
            if argument == destination or argument.startswith(destination + "/"):
                return data["mounts"][destination] + argument[len(destination):]
        return argument
    program = host(data["command"][1])
    status = subprocess.run([sys.executable, os.environ["FAKE_INSIDE"], program, str(root / "volumes"),
                             *[host(argument) for argument in data["command"][2:]]]).returncode
    locked()
    if data["rm"]:
        state["containers"].pop(name, None)
    elif name in state["containers"]:
        state["containers"][name]["running"] = False
    save()
    sys.exit(status)
elif command == "rm":
    if arguments[-1] in os.environ.get("FAKE_FAILED_RMS", "").split(","):
        sys.exit(1)
    request(arguments[-1], lambda: (state["containers"].pop(arguments[-1], None), save()))
elif command == "run":
    parsed = options(arguments[1:])
    request(parsed["name"], lambda: (new_container(parsed), save()))
    if parsed["name"].endswith("-build"):
        if os.environ.get("FAKE_SLOW_BUILD"):
            if parsed["name"] in state["containers"]:
                state["containers"][parsed["name"]]["running"] = True
                save()
            blocked(parsed["name"], "slow-build")
        target = Path(state["containers"][parsed["name"]]["mounts"]["/target"])
        for rewritten in filter(None, os.environ.get("FAKE_BUILD_REWRITES", "").split(",")):
            with open(target / rewritten, "w") as file:
                file.write("rewritten in place")
        written = int(os.environ.get("FAKE_BUILD_WRITES_GIB", "0"))
        if written:
            (target / "debug/deps").mkdir(parents=True, exist_ok=True)
            with open(target / "debug/deps" / f"output-{time.time_ns()}", "wb") as file:
                file.truncate(written * 1024 ** 3)
        sys.exit(int(os.environ.get("FAKE_BUILD_STATUS", "0")))
elif command == "image" and arguments[1] == "ls":
    label = arguments[arguments.index("--filter") + 1].split("=", 1)[1]
    for image in state["images"]:
        if image["label"] == label:
            print(image["id"])
elif command == "image" and arguments[1] == "rm":
    removed = set(arguments[3:])
    state["images"] = [image for image in state["images"] if image["id"] not in removed]
    save()
'''

# Runs volumes.py <command> as a container would, with the free space of the stand-in.
INSIDE = r'''import errno, os, sys
program, volumes_directory, arguments = sys.argv[1], sys.argv[2], sys.argv[3:]
sys.path.insert(0, os.path.dirname(program))
import volumes
disk = os.environ.get("FAKE_DISK_GIB", "1000")
def free_kib(path):
    if disk == "unreadable":
        raise OSError(5, "Input/output error")
    used = sum(volumes.size_kib(os.path.join(volumes_directory, name)) for name in os.listdir(volumes_directory))
    return int(disk) * 1024 * 1024 - used
# FAKE_FREE_LAGS: the disk states the free space of the first look until a sync of its file system
# ("sync") or for ever ("never"). The syncs are written to FAKE_ROOT/synced.
lag, first, synced = os.environ.get("FAKE_FREE_LAGS"), [], []
def written(top):
    synced.append(top)
    with open(os.path.join(os.path.dirname(volumes_directory), "synced"), "a") as file:
        file.write(top + "\n")
def reading(path):
    if synced and os.environ.get("FAKE_FREE_FAILS_AFTER_SYNC"):
        raise OSError(5, "Input/output error")
    first.append(free_kib(path))
    return first[0] if lag == "never" or lag == "sync" and not synced else first[-1]
volumes.free_kib, volumes.written = reading, written
# FAKE_UNWRITABLE: "record", "stamp" or both: a write of that file fails as on a full disk, and the
# record keeps the part that was written.
refused = [{"record": volumes.RECORD, "stamp": volumes.STAMP}[name]
           for name in os.environ.get("FAKE_UNWRITABLE", "").split(",") if name]
def full(path):
    return isinstance(path, (str, os.PathLike)) and os.path.basename(os.fspath(path)) in refused
def refusing(function):
    def call(path, *arguments, **options):
        if full(path):
            raise OSError(errno.ENOSPC, "No space left on device", os.fspath(path))
        return function(path, *arguments, **options)
    return call
def partly(path, mode="r", *arguments, **options):
    file = open(path, mode, *arguments, **options)
    if "w" in mode and full(path):
        file.write('{"kib": 1')
        file.close()
        raise OSError(errno.ENOSPC, "No space left on device", path)
    return file
volumes.open, os.open, os.utime = partly, refusing(os.open), refusing(os.utime)
volumes.SETTLE_SECONDS = float(os.environ.get("FAKE_SETTLE_SECONDS", "2"))
sys.exit(volumes.main(arguments))
'''


class Machine:
    """A checkout with the runner, the stand-in for docker, and its volumes."""

    def __init__(self, directory):
        self.root = Path(directory)
        tools = self.root / "checkout/tools"
        (tools / "linux").mkdir(parents=True)
        for name in ("run.sh", "volumes.py", "build_jobs.py", "cpu_sets.py", "image_inputs.py", "Dockerfile"):
            shutil.copy(Path(os.environ.get("JUNTO_RUNNER_UNDER_TEST", TOOLS / "linux/run.sh"))
                        if name == "run.sh" else TOOLS / "linux" / name, tools / "linux" / name)
        (self.root / "checkout/deploy").mkdir()
        shutil.copy(TOOLS.parent / "deploy/livekit-common.yaml", self.root / "checkout/deploy/livekit-common.yaml")
        self.linux = tools / "linux"
        bin_directory = self.root / "bin"
        bin_directory.mkdir()
        (bin_directory / "docker").write_text(DOCKER)
        (bin_directory / "docker").chmod(0o755)
        (self.root / "inside.py").write_text(INSIDE)
        (self.root / "volumes").mkdir()
        (self.root / "state.json").write_text(json.dumps({"volumes": {}, "containers": {}, "images": [], "counters": {}}))
        self.environment = dict(os.environ, PATH=f"{bin_directory}:{os.environ['PATH']}", FAKE_ROOT=str(self.root),
                                FAKE_INSIDE=str(self.root / "inside.py"), JUNTO_LINUX_SERVICES="none",
                                JUNTO_LINUX_CPUS="4", JUNTO_LINUX_MEMORY="6g", JUNTO_LINUX_CPU_FIRST="8")
        for name in list(self.environment):
            if name.startswith("JUNTO_") and name not in (
                    "JUNTO_LINUX_SERVICES", "JUNTO_LINUX_CPUS", "JUNTO_LINUX_MEMORY", "JUNTO_LINUX_CPU_FIRST"):
                del self.environment[name]
        user = (1000, 1000) if os.getuid() == 0 else (os.getuid(), os.getgid())
        self.environment["IMAGE_INPUTS"] = image_inputs.key(self.linux, [
            f"BUILD_UID={user[0]}", f"BUILD_GID={user[1]}", "JUNTO_LINUX_IMAGE=junto-linux"])

    def state(self):
        return json.loads((self.root / "state.json").read_text())

    def change(self, function):
        with open(self.root / "state.lock", "a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            state = self.state()
            function(state)
            (self.root / "state.json.test").write_text(json.dumps(state))
            os.replace(self.root / "state.json.test", self.root / "state.json")

    def volume(self, name, files=(), labels=None, age_days=0):
        """A volume with sparse files {path: GiB}; created `age_days` ago."""
        created = time.strftime("%Y-%m-%dT%H:%M:%S+00:00", time.gmtime(time.time() - age_days * DAY))
        self.change(lambda state: state["volumes"].__setitem__(name, {"labels": labels or {}, "created": created}))
        top = self.root / "volumes" / name
        top.mkdir(exist_ok=True)
        for path, size in dict(files).items():
            (top / path).parent.mkdir(parents=True, exist_ok=True)
            with open(top / path, "wb") as file:
                file.truncate(int(size * 1024 ** 3))
        return top

    def container(self, name, mounted, labels=None, running=False):
        self.change(lambda state: state["containers"].__setitem__(
            name, {"volumes": mounted, "mounts": {}, "labels": labels or {}, "command": [], "rm": False,
                   "running": running}))

    def image(self, identifier, prefix):
        self.change(lambda state: state["images"].append({"id": identifier, "label": f"junto-linux-image={prefix}"}))

    def commands(self):
        path = self.root / "commands"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def built(self):
        return [command for command in self.commands() if command[:1] == ["run"] and "junto-linux-build" in command]

    def run(self, extra=None, during=None):
        environment = dict(self.environment, **(extra or {}))
        process = subprocess.Popen(["/bin/sh", str(self.linux / "run.sh"), "true"], env=environment,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
        try:
            if during:
                during(process)
            stdout, stderr = process.communicate(timeout=120)
        finally:
            # No process of the run outlives its test.
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
        return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)


def files(top):
    return sorted(str(path.relative_to(top)) for path in Path(top).rglob("*") if path.is_file())


TARGET = {"debug/.fingerprint/unit-1/lib-unit": 0, "debug/deps/libunit-1.rlib": 10,
          "debug/incremental/unit-1/s-1/query-cache.bin": 0}


class Limits(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="junto-linux-volumes-")
        self.machine = Machine(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def test_a_volume_below_its_limit_keeps_its_files(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(set(TARGET) <= set(files(target)), files(target))
        self.assertIn("Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, measured in", result.stdout)
        self.assertIn("Volume junto-linux-cargo: 0.0 GiB of its limit of 8.0 GiB, measured in", result.stdout)
        self.assertEqual(len(self.machine.built()), 1)

    def test_above_its_limit_the_incremental_directories_go_first_and_the_rest_stays_when_that_is_enough(self):
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{
            "debug/incremental/unit-1/s-1/query-cache.bin": 30, "x86_64-unknown-linux-gnu/debug/incremental/b/c": 1,
            "debug/deps/libunit-1.rlib": 40}))
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size", "debug/.fingerprint/unit-1/lib-unit",
                                         "debug/deps/libunit-1.rlib"])
        self.assertIn("Volume junto-linux-target: above its limit of 60.0 GiB; removing its incremental directories",
                      result.stdout)
        self.assertIn("Volume junto-linux-target: 40.0 GiB without its incremental directories", result.stdout)
        self.assertNotIn("emptying", result.stdout)

    def test_a_volume_still_above_its_limit_is_emptied(self):
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/deps/libunit-1.rlib": 61}))
        cargo = self.machine.volume("junto-linux-cargo", {"src/index/crate-1/.cargo-ok": 0,
                                                          "cache/index/crate-1.crate": 9})
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size"])
        self.assertEqual(files(cargo), [".junto-linux-run", ".junto-linux-size"])
        self.assertIn("Volume junto-linux-target: 61.0 GiB, above its limit of 60.0 GiB; emptying it", result.stdout)
        self.assertIn("Volume junto-linux-cargo: 9.0 GiB, above its limit of 8.0 GiB; emptying it", result.stdout)
        self.assertNotIn("Volume junto-linux-cargo: above its limit of 8.0 GiB; removing its incremental", result.stdout)
        self.assertEqual(result.stdout.count(": emptied in "), 2)

    def test_the_limits_can_be_set(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"JUNTO_LINUX_TARGET_LIMIT_GIB": "9"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size"])

    def test_an_unchanged_volume_is_not_measured_again(self):
        self.machine.volume("junto-linux-target", TARGET)
        self.machine.run()
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stdout, r"Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, as measured at "
                                        r"\S+; not measured again")
        # The build of the stand-in writes no output; the check after it measures nothing either.
        self.assertNotIn("measured in", result.stdout)

    def test_a_file_that_a_build_only_rewrites_in_place_is_no_new_output(self):
        # Cargo rewrites the dep-info file of each root unit at every build, also when nothing is compiled.
        self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/libunit.d": 0}))
        result = self.machine.run({"FAKE_BUILD_REWRITES": "debug/libunit.d,debug/.fingerprint/unit-1/lib-unit"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.count("Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, measured in"), 1)
        self.assertRegex(result.stdout, r"Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, as measured at "
                                        r"\S+; not measured again")

    def test_output_of_the_build_is_measured_after_it_and_kept_within_the_limit(self):
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/deps/libunit-1.rlib": 50}))
        result = self.machine.run({"FAKE_BUILD_WRITES_GIB": "15"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Volume junto-linux-target: 50.0 GiB of its limit", result.stdout)
        self.assertIn("Volume junto-linux-target: 65.0 GiB, above its limit of 60.0 GiB; emptying it", result.stdout)
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size"])
        lines = result.stdout.splitlines()
        self.assertGreater(next(number for number, line in enumerate(lines) if "65.0 GiB" in line),
                           next(number for number, line in enumerate(lines) if "50.0 GiB" in line))

    def test_a_volume_that_another_container_uses_is_not_trimmed_or_emptied(self):
        for state in ("running", "created"):
            with self.subTest(state=state):
                target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/deps/libunit-1.rlib": 70}))
                self.machine.container(f"junto-linux-api-build-{state}", ["junto-linux-target"], running=state == "running")
                result = self.machine.run()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue(set(TARGET) <= set(files(target)), files(target))
                self.assertIn(f"Volumes junto-linux-target and junto-linux-cargo: used by junto-linux-api-build-{state}; "
                              "nothing is measured or removed", result.stdout)
                self.machine.change(lambda data: data["containers"].clear())

    def test_another_run_that_starts_between_the_creation_and_the_look_stops_the_removal(self):
        # Another instance of the prefix creates its marking container after the container that
        # removes was created, and before the look at the containers of the volumes.
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/deps/libunit-1.rlib": 70}))
        result = self.machine.run({"FAKE_APPEARS": "junto-linux-api-volumes=junto-linux-target", "FAKE_APPEARS_ON": "ps:2"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(set(TARGET) <= set(files(target)), files(target))
        self.assertIn("used by junto-linux-api-volumes; nothing is measured or removed", result.stdout)
        created = [command for command in self.machine.commands() if command[:1] == ["create"]]
        look = next(number for number, command in enumerate(self.machine.commands()) if command[:1] == ["ps"]
                    and "label=junto-linux-volumes=remove" not in command)
        removal = next(number for number, command in enumerate(self.machine.commands())
                       if command[:1] == ["create"] and "junto-linux-volumes=remove" in command)
        self.assertLess(removal, look, created)

    def test_the_build_container_is_gone_before_the_check_after_the_command(self):
        result = self.machine.run({"FAKE_BUILD_WRITES_GIB": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        commands = self.machine.commands()
        removal = commands.index(["rm", "-f", "-v", "junto-linux-build"])
        checks = [number for number, command in enumerate(commands)
                  if command[:1] == ["create"] and "junto-linux-volumes-check" in command]
        self.assertLess(commands.index(self.machine.built()[0]), removal)
        self.assertLess(removal, checks[-1])
        self.assertIn("Volume junto-linux-target: 1.0 GiB of its limit", result.stdout)

    def test_a_build_container_that_was_not_removed_keeps_the_volumes_after_the_command(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_BUILD_WRITES_GIB": "55", "FAKE_BUILD_STATUS": "37",
                                   "FAKE_FAILED_RMS": "junto-linux-build"})
        self.assertEqual(result.returncode, 37, result.stderr)
        self.assertIn("Volumes junto-linux-target and junto-linux-cargo: used by junto-linux-build; "
                      "nothing is measured or removed", result.stdout)
        self.assertIn("debug/deps/libunit-1.rlib", files(target))
        self.assertNotIn("emptying", result.stdout)

    def test_a_run_waits_until_a_removal_of_another_run_has_ended_before_it_builds(self):
        self.machine.volume("junto-linux-target", TARGET)
        self.machine.container("junto-linux-api-volumes-check", ["junto-linux-target"], {"junto-linux-volumes": "remove"},
                               running=True)
        result = self.machine.run({"FAKE_VANISHES": "junto-linux-api-volumes-check", "FAKE_VANISHES_AT": "5"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Volumes of junto-linux: waiting until junto-linux-api-volumes-check of another run has ended",
                      result.stdout)
        commands = self.machine.commands()
        self.assertEqual(len(self.machine.built()), 1)
        self.assertIn(["vanished", "junto-linux-api-volumes-check"], commands)
        self.assertLess(commands.index(["vanished", "junto-linux-api-volumes-check"]),
                        commands.index(self.machine.built()[0]))

    def test_too_little_free_space_empties_the_target_and_the_build_starts_when_that_is_enough(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "28"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Free space of the Docker volumes: 18.0 GiB, below the level of 20.0 GiB; emptying the volume "
                      "junto-linux-target", result.stdout)
        self.assertIn("Free space of the Docker volumes: 28.0 GiB; the build needs 20.0 GiB", result.stdout)
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size"])
        self.assertEqual(len(self.machine.built()), 1)

    def test_space_that_emptying_released_counts_once_the_disk_states_it(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "28", "FAKE_FREE_LAGS": "sync"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Free space of the Docker volumes: 28.0 GiB; the build needs 20.0 GiB", result.stdout)
        self.assertEqual(len(self.machine.built()), 1)
        synced = self.machine.root / "synced"
        self.assertTrue(synced.exists(), "no sync of the file system")
        self.assertEqual(set(synced.read_text().split()), {str(self.machine.root / "volumes/junto-linux-target")})

    def test_space_that_the_disk_does_not_state_after_emptying_does_not_start_the_build(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "28", "FAKE_FREE_LAGS": "never", "FAKE_SETTLE_SECONDS": "1"})
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("The build does not start: the disk of the Docker volumes has 18.0 GiB free, below the level of "
                      "20 GiB (JUNTO_LINUX_FREE_GIB)", result.stderr)
        self.assertEqual(self.machine.built(), [])

    def test_free_space_that_cannot_be_read_after_emptying_gives_a_warning_and_the_build_starts(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "28", "FAKE_FREE_FAILS_AFTER_SYNC": "1"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("emptying the volume junto-linux-target", result.stdout)
        self.assertIn("warning: the free space of the Docker volumes could not be read", result.stdout)
        self.assertIn("warning: the free space of the Docker volumes could not be read; the build starts", result.stderr)
        self.assertEqual(len(self.machine.built()), 1)

    def test_too_little_free_space_after_emptying_the_target_stops_the_run_before_the_build(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "15"})
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(self.machine.built(), [])
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size"])
        self.assertIn("The build does not start: the disk of the Docker volumes has 15.0 GiB free, below the level of "
                      "20 GiB (JUNTO_LINUX_FREE_GIB)", result.stderr)
        self.assertNotIn("junto-linux-volumes", self.machine.state()["containers"])
        result = self.machine.run({"FAKE_DISK_GIB": "30", "JUNTO_LINUX_FREE_GIB": "31"})
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("has 30.0 GiB free, below the level of 31 GiB", result.stderr)
        self.assertEqual(self.machine.built(), [])

    def test_leftovers_of_an_interrupted_trim_are_removed_with_a_line(self):
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/.junto-linux-removing-7-0/a/b": 1}))
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Volume junto-linux-target: removing debug/.junto-linux-removing-7-0, left by an interrupted removal",
                      result.stdout)
        self.assertNotIn("debug/.junto-linux-removing-7-0/a/b", files(target))

    def test_free_space_that_emptying_the_target_makes_enough_starts_the_build(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "40", "JUNTO_LINUX_FREE_GIB": "35"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Free space of the Docker volumes: 40.0 GiB; the build needs 35.0 GiB", result.stdout)
        self.assertEqual(len(self.machine.built()), 1)

    def test_free_space_of_a_volume_in_use_stops_the_run_without_emptying_it(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        self.machine.container("junto-linux-api-build", ["junto-linux-target"])
        result = self.machine.run({"FAKE_DISK_GIB": "25"})
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertTrue(set(TARGET) <= set(files(target)))
        self.assertEqual(self.machine.built(), [])

    def test_free_space_that_cannot_be_read_gives_a_warning_and_the_build_starts(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "unreadable"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("warning: the free space of the Docker volumes could not be read", result.stdout)
        self.assertIn("warning: the free space of the Docker volumes could not be read; the build starts", result.stderr)
        self.assertEqual(len(self.machine.built()), 1)

    def test_a_wrong_setting_ends_the_run_with_status_2_and_its_name(self):
        for name, value in [("JUNTO_LINUX_TARGET_LIMIT_GIB", "0"), ("JUNTO_LINUX_TARGET_LIMIT_GIB", "1.5"),
                            ("JUNTO_LINUX_CARGO_LIMIT_GIB", "eight"), ("JUNTO_LINUX_CARGO_LIMIT_GIB", "00"),
                            ("JUNTO_LINUX_FREE_GIB", "-1"), ("JUNTO_LINUX_UNUSED_DAYS", "7d"),
                            ("JUNTO_LINUX_VOLUME_CHECK", "some")]:
            with self.subTest(name=name, value=value):
                result = self.machine.run({name: value})
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(name, result.stderr)
                self.assertEqual(self.machine.built(), [])

    def test_the_status_of_the_command_stays_when_the_check_after_it_fails(self):
        for build in ("0", "37"):
            with self.subTest(build=build):
                self.machine.volume("junto-linux-target", TARGET)
                # The first start is the check before the build, the second the check after it.
                result = self.machine.run({"FAKE_BUILD_STATUS": build, "FAKE_FAILED_STARTS": "2",
                                           "FAKE_BUILD_WRITES_GIB": "1"})
                self.assertEqual(result.returncode, int(build), result.stderr)
                self.assertIn("warning: the check of the volumes after the command ended with status", result.stderr)
                self.machine.change(lambda data: data["counters"].clear())

    def test_the_status_of_the_command_stays_when_a_signal_ends_the_check_after_it(self):
        for build in ("0", "37"):
            with self.subTest(build=build):
                self.machine.volume("junto-linux-target", TARGET)
                (self.machine.root / "slow-start").unlink(missing_ok=True)

                def during(process):
                    deadline = time.monotonic() + 60
                    while not (self.machine.root / "slow-start").exists():
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(0.05)
                    process.send_signal(signal.SIGTERM)

                began = time.monotonic()
                result = self.machine.run({"FAKE_BUILD_STATUS": build, "FAKE_SLOW_STARTS": "2",
                                           "FAKE_BUILD_WRITES_GIB": "1"}, during)
                self.assertEqual(result.returncode, int(build), result.stderr)
                self.assertLess(time.monotonic() - began, 20)
                self.machine.change(lambda data: data["counters"].clear())

    def test_a_check_that_fails_before_the_build_starts_the_build_with_a_warning(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_FAILED_STARTS": "1", "FAKE_BUILD_WRITES_GIB": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the volumes were not checked: the container junto-linux-volumes-check ended with "
                      "status 125", result.stderr)
        self.assertNotIn("the check of the volumes ended with status", result.stderr)
        self.assertEqual(len(self.machine.built()), 1)
        # A container that did not start is removed, and the check after the build runs.
        self.assertNotIn("warning: the check of the volumes after the command", result.stderr)
        self.assertIn("Volume junto-linux-target: 11.0 GiB of its limit", result.stdout)

    def test_no_build_starts_when_the_check_was_killed_during_its_removal(self):
        self.machine.volume("junto-linux-target", TARGET)

        def during(process):
            deadline = time.monotonic() + 60
            while not (self.machine.root / "slow-start").exists():
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.05)
            listed = subprocess.run(["pgrep", "-s", str(process.pid), "-f", "volumes.py before"],
                                    capture_output=True, text=True).stdout.split()
            self.assertEqual(len(listed), 1, listed)
            os.kill(int(listed[0]), signal.SIGKILL)

        result = self.machine.run({"FAKE_SLOW_STARTS": "1"}, during)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("The build does not start: the check of the volumes ended with status 137", result.stderr)
        self.assertEqual(self.machine.built(), [])
        self.assertEqual(self.machine.state()["containers"], {})
        self.assertEqual(self.machine.state()["networks"], [])

    def test_no_build_starts_when_the_check_cannot_start(self):
        programs = self.machine.root / "programs"
        programs.mkdir()
        for status in ("126", "127"):
            with self.subTest(status=status):
                (programs / "python3").write_text(
                    f'#!/bin/sh\ncase "$1" in */volumes.py) exit {status} ;; esac\nexec {sys.executable} "$@"\n')
                (programs / "python3").chmod(0o755)
                path = f"{programs}:{self.machine.environment['PATH']}"
                result = self.machine.run({"PATH": path})
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(f"The build does not start: the check of the volumes ended with status {status}",
                              result.stderr)
                self.assertEqual(self.machine.built(), [])

    def test_an_unexpected_fault_of_the_sweep_gives_a_warning_and_the_check_and_the_build_go_on(self):
        self.machine.volume("junto-linux-target", TARGET)
        self.machine.volume("junto-old-target", {"a": 1}, {"junto-linux-volume": "junto-old"})
        self.machine.change(lambda state: state["volumes"]["junto-old-target"].update(created="not a time"))
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("warning: the volumes of unused prefixes were not examined: Invalid isoformat string",
                      result.stderr)
        self.assertIn("Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, measured in", result.stdout)
        self.assertNotIn("the check of the volumes ended with status", result.stderr)
        self.assertEqual(len(self.machine.built()), 1)

    def test_a_record_or_stamp_that_cannot_be_written_does_not_hide_too_little_free_space(self):
        for unwritable in ("record", "stamp", "record,stamp"):
            with self.subTest(unwritable=unwritable):
                target = self.machine.volume("junto-linux-target", TARGET)
                result = self.machine.run({"FAKE_DISK_GIB": "15", "FAKE_UNWRITABLE": unwritable})
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertEqual(self.machine.built(), [])
                self.assertIn("emptying the volume junto-linux-target", result.stdout)
                self.assertIn("The build does not start: the disk of the Docker volumes has 15.0 GiB free", result.stderr)
                for name in unwritable.split(","):
                    written = {"record": ".junto-linux-size", "stamp": ".junto-linux-run"}[name]
                    self.assertIn(f"warning: {target / written} was not written: [Errno 28] No space left on device",
                                  result.stdout)
                self.machine.change(lambda data: data["containers"].clear())

    def test_a_record_that_cannot_be_written_lets_the_emptying_reach_the_level_and_the_build_start(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_DISK_GIB": "28", "FAKE_UNWRITABLE": "record,stamp"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("emptying the volume junto-linux-target", result.stdout)
        self.assertIn("Free space of the Docker volumes: 28.0 GiB; the build needs 20.0 GiB", result.stdout)
        self.assertNotIn("the check of the volumes ended with status", result.stderr)
        self.assertEqual(len(self.machine.built()), 1)

    def test_a_record_written_in_part_is_not_read_as_a_size(self):
        target = self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_UNWRITABLE": "record"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((target / ".junto-linux-size").read_text(), '{"kib": 1')
        result = self.machine.run()
        self.assertIn("Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, measured in", result.stdout)

    def before(self, extra):
        """Runs `volumes.py before` in this process, with a retry of two seconds in place of its bound."""
        output, errors = io.StringIO(), io.StringIO()
        with mock.patch.dict(os.environ, dict(self.machine.environment, **extra), clear=True), \
                mock.patch.object(volumes, "RETRY_SECONDS", 2, create=True), \
                contextlib.redirect_stdout(output), contextlib.redirect_stderr(errors):
            status = volumes.main(["before", "junto-linux", "junto-linux", "junto-linux-build:1", "8-11", "60", "8", "20", "7"])
        return status, output.getvalue(), errors.getvalue()

    def test_no_build_starts_when_the_container_that_marks_the_volumes_was_not_created(self):
        self.machine.volume("junto-linux-target", TARGET)
        result = self.machine.run({"FAKE_FAILED_CREATES": "junto-linux-volumes"})
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("The build does not start: the container junto-linux-volumes, which marks the volumes as used, "
                      "was not created", result.stderr)
        self.assertNotIn("the build starts", result.stderr)
        self.assertEqual(self.machine.built(), [])

    def test_a_short_failure_of_the_look_at_the_containers_is_retried(self):
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/deps/libunit-1.rlib": 70}))
        result = self.machine.run({"FAKE_FAILED_PS": "1,2"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("warning", result.stderr)
        self.assertEqual(files(target), [".junto-linux-run", ".junto-linux-size"])
        self.assertEqual(len(self.machine.built()), 1)

    def test_no_build_starts_when_a_look_at_the_containers_keeps_failing(self):
        for name, failed in [("first", range(1, 100)), ("last", range(3, 100))]:
            with self.subTest(look=name):
                self.machine.volume("junto-linux-target", TARGET)
                self.machine.change(lambda data: (data["counters"].clear(), data["containers"].clear()))
                status, output, errors = self.before({"FAKE_FAILED_PS": ",".join(map(str, failed))})
                self.assertEqual(status, 3, output + errors)
                self.assertIn("The build does not start: the containers of the volumes of junto-linux were not listed",
                              errors)

    def test_no_build_starts_when_the_own_check_did_not_end_and_was_not_removed(self):
        self.machine.volume("junto-linux-target", TARGET)
        status, output, errors = self.before({"FAKE_FAILED_STARTS": "1", "FAKE_FAILED_RMS": "junto-linux-volumes-check"})
        self.assertEqual(status, 3, output + errors)
        self.assertIn("The build does not start: junto-linux-volumes-check may still remove files from the volumes of "
                      "junto-linux", errors)

    def kill_the_runner(self, extra, ready, others=()):
        """Runs the runner, sends KILL to its shell once `ready()`, and returns the commands of the run
        and the seconds until no container but `others` and no network was left."""
        ended = {}

        def during(process):
            deadline = time.monotonic() + 60
            while not ready():
                self.assertLess(time.monotonic(), deadline, "the stage was not reached")
                self.assertIsNone(process.poll())
                time.sleep(0.05)
            began = time.monotonic()
            os.kill(process.pid, signal.SIGKILL)
            # The parent of the runner, the lock program, waits for it at once.
            process.wait()
            while time.monotonic() - began < 20 and (
                    set(self.machine.state()["containers"]) - set(others) or self.machine.state()["networks"]):
                time.sleep(0.1)
            ended["seconds"] = time.monotonic() - began

        self.machine.run(extra, during)
        state = self.machine.state()
        self.assertEqual(sorted(set(state["containers"]) - set(others)), [])
        self.assertEqual(state["networks"], [])
        self.assertLess(ended["seconds"], 20)
        return self.machine.commands()

    def test_a_kill_of_the_runner_leaves_no_container_and_no_network(self):
        for stage, extra, marker in [("check before the build", {"FAKE_SLOW_STARTS": "1"}, "slow-start"),
                                     ("build", {"FAKE_SLOW_BUILD": "1"}, "slow-build"),
                                     ("check after the build", {"FAKE_SLOW_STARTS": "2"}, "slow-start")]:
            with self.subTest(stage=stage):
                self.machine.volume("junto-linux-target", TARGET)
                self.machine.change(lambda data: data.update(counters={}, containers={}, networks=[]))
                (self.machine.root / marker).unlink(missing_ok=True)
                self.kill_the_runner(extra, (self.machine.root / marker).exists)

    def test_a_check_that_outlives_its_killed_runner_creates_no_container_after_the_removal(self):
        self.machine.volume("junto-linux-target", TARGET)
        other = "junto-linux-api-volumes-check"
        self.machine.container(other, ["junto-linux-target"], {"junto-linux-volumes": "remove"}, running=True)
        commands = self.kill_the_runner({"FAKE_VANISHES": other, "FAKE_VANISHES_AT": "4"},
                                        lambda: "label=junto-linux-volumes=remove" in str(self.machine.commands()),
                                        others=[other])
        removal = commands.index(["rm", "-f", "-v", "junto-linux-volumes"])
        self.assertFalse([command for command in commands[removal:] if command[:1] in (["create"], ["start"])],
                         commands[removal:])

    def test_a_ci_run_does_none_of_this(self):
        target = self.machine.volume("junto-linux-target", dict(TARGET, **{"debug/deps/libunit-1.rlib": 70}))
        self.machine.volume("junto-old-target", {"a": 1}, {"junto-linux-volume": "junto-old"}, age_days=30)
        result = self.machine.run({"JUNTO_LINUX_VOLUME_CHECK": "none", "FAKE_DISK_GIB": "5"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(set(TARGET) <= set(files(target)))
        self.assertIn("junto-old-target", self.machine.state()["volumes"])
        commands = self.machine.commands()
        self.assertIn(["volume", "create", "junto-linux-cargo"], commands)
        self.assertFalse([command for command in commands if command[:1] in (["create"], ["start"], ["ps"])
                          or command[:2] == ["volume", "ls"]], commands)
        self.assertEqual(len(self.machine.built()), 1)

    def test_the_volumes_of_a_run_have_the_label_of_their_prefix(self):
        self.machine.run({"JUNTO_LINUX_PREFIX": "junto-linux-other"})
        commands = self.machine.commands()
        for name in ("junto-linux-other-cargo", "junto-linux-other-target"):
            self.assertIn(["volume", "create", "--label", "junto-linux-volume=junto-linux-other", name], commands)


def free(path):
    with open(path, "a") as probe:
        try:
            fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        return True


def group_alive(group):
    try:
        os.killpg(group, 0)
    except ProcessLookupError:
        return False
    return True


class Ends(unittest.TestCase):
    """A run that is ended while a request to Docker is open, or whose names another run took."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="junto-linux-volumes-")
        self.machine = Machine(self.directory.name)
        self.machine.volume("junto-linux-target", TARGET)

    def tearDown(self):
        self.directory.cleanup()

    def end(self, hold, signal_number, whole_group=False, seconds=1, extra=None):
        """Holds the request `hold`, sends the signal to the runner or to its whole group once the
        request is open, and checks that the lock is free only after the last process of the run has
        ended, and that no container and no network of the run is left once the daemon did the
        request. Returns the status of the runner and its output."""
        lock_path = self.machine.root / "heavy.lock"
        environment = dict(self.machine.environment, FAKE_HOLD=hold, FAKE_HOLD_SECONDS=str(seconds), **(extra or {}))
        with open(lock_path, "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            process = subprocess.Popen(["/bin/sh", str(self.machine.linux / "run.sh"), "true"], env=environment,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                       start_new_session=True, pass_fds=[lock.fileno()])
        try:
            deadline = time.monotonic() + 60
            while not (self.machine.root / "held").exists():
                self.assertLess(time.monotonic(), deadline, "the request was not made")
                self.assertIsNone(process.poll(), "the runner ended before the request")
                time.sleep(0.02)
            if whole_group:
                os.killpg(process.pid, signal_number)
            else:
                process.send_signal(signal_number)
            if signal_number == signal.SIGKILL:
                # The parent of the runner, the lock program, waits for it at once.
                process.wait()
            stdout, stderr = process.communicate(timeout=60)
            early = []
            deadline = time.monotonic() + 30
            while group_alive(process.pid) and time.monotonic() < deadline:
                if free(lock_path):
                    early.append(subprocess.run(["ps", "-o", "pid=,args=", "-g", str(process.pid)],
                                                capture_output=True, text=True).stdout)
                time.sleep(0.02)
            self.assertFalse(group_alive(process.pid), "a process of the run still runs")
            self.assertEqual([listing for listing in early if listing.strip()], [],
                             "the lock was free while a process of the run ran")
            self.assertTrue(free(lock_path))
            deadline = time.monotonic() + 30
            while not (self.machine.root / "finished").exists():
                self.assertLess(time.monotonic(), deadline, "the daemon did not do the request")
                time.sleep(0.05)
            state = self.machine.state()
            self.assertEqual(sorted(state["containers"]), [], self.machine.commands())
            self.assertEqual(state["networks"], [], self.machine.commands())
            return process.returncode, stdout, stderr
        finally:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()

    def reset(self):
        for marker in ("holding", "held", "finished", "slow-build"):
            (self.machine.root / marker).unlink(missing_ok=True)
        self.machine.change(lambda data: data.update(counters={}, containers={}, networks=[]))

    def test_a_term_while_a_container_is_created_leaves_no_container_after_the_run(self):
        for hold in ("create:junto-linux-volumes", "create:junto-linux-volumes-check", "run:junto-linux-build"):
            for whole_group in (False, True):
                with self.subTest(hold=hold, whole_group=whole_group):
                    self.reset()
                    self.end(hold, signal.SIGTERM, whole_group, seconds=0.5 if whole_group else 1,
                             extra={"FAKE_SLOW_BUILD": "1"})

    def test_a_kill_of_the_runner_while_the_build_container_is_created_leaves_no_container(self):
        self.end("run:junto-linux-build", signal.SIGKILL, seconds=2, extra={"FAKE_SLOW_BUILD": "1"})

    def test_a_run_whose_network_docker_refuses_removes_nothing_of_the_other_run(self):
        # Another run took the names after the look, or the look failed for a moment.
        other = ["junto-linux-build", "junto-linux-volumes"]
        for name in other:
            self.machine.container(name, ["junto-linux-target"])
        self.machine.change(lambda data: data.update(networks=["junto-linux-tests"]))
        result = self.machine.run({"FAKE_INSPECT_FAILS": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("network with name junto-linux-tests already exists", result.stderr)
        time.sleep(2)
        state = self.machine.state()
        self.assertEqual(sorted(state["containers"]), other, self.machine.commands())
        self.assertEqual(state["networks"], ["junto-linux-tests"])
        self.assertEqual(self.machine.built(), [])

    def test_a_signal_during_the_removal_of_the_build_container_keeps_the_status_of_the_command(self):
        def during(process):
            deadline = time.monotonic() + 60
            while not (self.machine.root / "held").exists():
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.02)
            process.send_signal(signal.SIGTERM)

        result = self.machine.run({"FAKE_HOLD": "rm:junto-linux-build", "FAKE_BUILD_STATUS": "37"}, during)
        self.assertEqual(result.returncode, 37, result.stderr)


class UnusedPrefixes(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="junto-linux-volumes-")
        self.machine = Machine(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def prefix(self, prefix, days, labelled=True, stamp_days=None):
        label = {"junto-linux-volume": prefix} if labelled else {}
        for kind in ("target", "cargo"):
            top = self.machine.volume(f"{prefix}-{kind}", {"a": 1}, label, age_days=days)
            if stamp_days is not None:
                (top / ".junto-linux-run").touch()
                moment = time.time() - stamp_days * DAY
                os.utime(top / ".junto-linux-run", (moment, moment))
        self.machine.image(f"sha256:{prefix}-1", prefix)
        self.machine.image(f"sha256:{prefix}-2", prefix)

    def test_only_the_labelled_prefix_without_a_recent_run_and_unused_goes(self):
        self.prefix("junto-linux-old", 30, stamp_days=8)
        self.prefix("junto-linux-recent", 30, stamp_days=2)
        self.prefix("junto-linux-new", 1)
        self.prefix("junto-linux-unlabelled", 30, labelled=False)
        self.prefix("junto-linux-used", 30, stamp_days=8)
        self.machine.container("junto-linux-used-build", ["junto-linux-used-target"])
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        state = self.machine.state()
        self.assertEqual(sorted(state["volumes"]),
                         ["junto-linux-cargo", "junto-linux-new-cargo", "junto-linux-new-target", "junto-linux-recent-cargo",
                          "junto-linux-recent-target", "junto-linux-target", "junto-linux-unlabelled-cargo",
                          "junto-linux-unlabelled-target", "junto-linux-used-cargo", "junto-linux-used-target"])
        self.assertEqual(sorted(image["id"] for image in state["images"] if "old" in image["id"]), [])
        self.assertEqual(len([image for image in state["images"] if "old" not in image["id"]]), 8)
        for name in ("junto-linux-old-target", "junto-linux-old-cargo"):
            self.assertRegex(result.stdout, rf"Prefix junto-linux-old: no run since \S+; removed its volume {name}\n")
        self.assertIn("Prefix junto-linux-old: removed its image chain of 2 images", result.stdout)
        self.assertIn("Prefix junto-linux-used: its volumes are used by junto-linux-used-build; kept", result.stdout)
        self.assertFalse([command for command in self.machine.commands() if command[:2] == ["volume", "rm"]
                          and "old" not in command[2]])
        self.assertFalse([command for command in self.machine.commands() if "--force" in command or "-f" in command
                          and command[:1] != ["rm"]])
        own = {"junto-linux-target", "junto-linux-cargo"}
        other = [(command, mount) for command in self.machine.commands() for option, mount in zip(command, command[1:])
                 if option == "--mount" and "type=volume" in mount.split(",")
                 and not {f"src={volume}" for volume in own} & set(mount.split(","))]
        self.assertTrue(other)
        self.assertFalse([pair for pair in other if "readonly" not in pair[1].split(",")], other)

    def test_the_age_can_be_set_and_the_own_prefix_stays(self):
        self.prefix("junto-linux-check", 0, stamp_days=0.01)
        result = self.machine.run({"JUNTO_LINUX_UNUSED_DAYS": "0"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("junto-linux-check-target", self.machine.state()["volumes"])
        self.assertIn("junto-linux-target", self.machine.state()["volumes"])
        self.assertFalse([image for image in self.machine.state()["images"] if "check" in image["id"]])

    def test_a_volume_that_docker_refuses_to_remove_keeps_the_images(self):
        self.prefix("junto-linux-old", 30, stamp_days=8)
        # A run of the old prefix starts after the look and before the removal.
        result = self.machine.run({"FAKE_APPEARS": "junto-linux-old-volumes=junto-linux-old-cargo",
                                   "FAKE_APPEARS_ON": "start:1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("junto-linux-old-cargo", self.machine.state()["volumes"])
        self.assertIn("its volume junto-linux-old-cargo stays: Error response from daemon", result.stdout)
        self.assertEqual(len([image for image in self.machine.state()["images"] if "old" in image["id"]]), 2)


class Removal(unittest.TestCase):
    """The order of a removal, on a real directory tree."""

    PATHS = ["debug/.fingerprint/a-1/lib-a", "debug/.fingerprint/a-1/dep-lib-a", "debug/deps/liba-1.rlib",
             "debug/build/b-2/out/generated.rs", "debug/incremental/a-1/s-1/dep-graph.bin",
             "x86_64-unknown-linux-gnu/debug/.fingerprint/c-3/lib-c",
             "x86_64-unknown-linux-gnu/debug/deps/libc-3.rlib",
             "x86_64-unknown-linux-gnu/debug/incremental/c-3/s-1/query-cache.bin",
             "inner/part/nested/debug/.fingerprint/n-1/lib-n", "inner/part/nested/debug/build/n-1/out/generated.rs",
             "ci-tools/.crates2.json", "ci-tools/bin/tool",
             "src/index-1/crate-1.0.0/.cargo-ok", "src/index-1/crate-1.0.0/src/lib.rs"]

    def tree(self, top):
        for path in self.PATHS:
            (top / path).parent.mkdir(parents=True, exist_ok=True)
            (top / path).write_text("x" * 4096)

    def steps(self, top, function, cut=None, files_apart=False):
        """Runs `function(removal)` with each rename, each directory made durable and each removal as a
        step, or with `files_apart` the removal of each file, and raises KeyboardInterrupt in place of
        step number `cut`. Returns the steps made."""
        made = []
        rename, durable = os.rename, getattr(volumes, "durable", None)

        def step(kind, path, action):
            if len(made) == cut:
                raise KeyboardInterrupt
            made.append((kind, os.path.relpath(path, top)))
            action()

        with mock.patch.object(volumes.os, "rename", lambda old, new: step("rename", old, lambda: rename(old, new))), \
                mock.patch.object(volumes, "durable", lambda path: step("durable", path, lambda: durable(path)),
                                  create=True):
            def removal(path):
                for file in sorted(Path(path).rglob("*")) if files_apart and os.path.isdir(path) else []:
                    if file.is_file():
                        step("remove", file, file.unlink)
                step("remove", path, lambda: volumes.remove(path))

            function(removal)
        return made

    def test_emptying_renames_each_entry_at_the_top_and_makes_that_durable_before_the_first_removal(self):
        with tempfile.TemporaryDirectory() as directory:
            top = Path(directory)
            self.tree(top)
            made = self.steps(top, lambda removal: volumes.empty(directory, removal))
            self.assertEqual(files(top), [])
            self.assertEqual([kind for kind, _ in made], ["rename"] * 5 + ["durable"] + ["remove"] * 5, made)
            self.assertEqual(made[5], ("durable", "."))
            self.assertEqual(sorted(path for kind, path in made if kind == "rename"),
                             ["ci-tools", "debug", "inner", "src", "x86_64-unknown-linux-gnu"])
            self.assertFalse([path for kind, path in made if kind == "remove" and not path.startswith(volumes.REMOVING)])

    def test_an_emptying_cut_at_any_step_leaves_each_entry_at_the_top_complete_or_gone(self):
        with tempfile.TemporaryDirectory() as directory:
            self.tree(Path(directory))
            count = len(self.steps(Path(directory), lambda removal: volumes.empty(directory, removal),
                                   files_apart=True))
        for cut in range(count):
            with self.subTest(cut=cut), tempfile.TemporaryDirectory() as directory:
                top = Path(directory)
                self.tree(top)
                with self.assertRaises(KeyboardInterrupt):
                    self.steps(top, lambda removal: volumes.empty(directory, removal), cut, files_apart=True)
                left = files(top)
                for entry in {path.split("/")[0] for path in self.PATHS}:
                    found = [path for path in left if path.startswith(entry + "/")]
                    self.assertIn(found, ([path for path in sorted(self.PATHS) if path.startswith(entry + "/")], []),
                                  left)

    def test_after_an_emptying_cut_at_any_step_the_next_check_removes_the_rest_and_states_no_smaller_size(self):
        with tempfile.TemporaryDirectory() as directory:
            self.tree(Path(directory))
            volumes.measure(directory)
            count = len(self.steps(Path(directory), lambda removal: volumes.empty(directory, removal)))
        for cut in range(count):
            with self.subTest(cut=cut), tempfile.TemporaryDirectory() as directory:
                self.tree(Path(directory))
                volumes.measure(directory)
                with self.assertRaises(KeyboardInterrupt):
                    self.steps(Path(directory), lambda removal: volumes.empty(directory, removal), cut)
                with contextlib.redirect_stdout(io.StringIO()):
                    size = volumes.keep_within(directory, "v", GIB, True)
                self.assertEqual(volumes.leftovers(directory), [])
                self.assertGreaterEqual(size, volumes.size_kib(directory))

    def test_trimming_renames_each_incremental_directory_and_makes_that_durable_before_it_removes_it(self):
        with tempfile.TemporaryDirectory() as directory:
            top = Path(directory)
            self.tree(top)
            made = self.steps(top, lambda removal: volumes.trim(directory, removal))
            self.assertEqual([kind for kind, _ in made], ["rename"] * 2 + ["durable"] * 2 + ["remove"] * 2, made)
            self.assertEqual(sorted(path for kind, path in made if kind == "durable"),
                             ["debug", "x86_64-unknown-linux-gnu/debug"])
        with tempfile.TemporaryDirectory() as directory:
            top = Path(directory)
            self.tree(top)
            with self.assertRaises(KeyboardInterrupt):
                self.steps(top, lambda removal: volumes.trim(directory, removal), 4)
            self.assertFalse([path for path in files(top) if "/incremental/" in f"/{path}"], files(top))
            self.assertEqual(len(volumes.leftovers(str(top))), 2)
            self.assertIn("debug/deps/liba-1.rlib", files(top))


if __name__ == "__main__":
    unittest.main()
