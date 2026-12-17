#!/usr/bin/env python3
"""Tests of the limits of the volumes of the Linux build runner (ADR 0905): within-limits.sh and
volumes.py with real processes, locks and directories, and run.sh and the sweep of unused prefixes
with a stand-in for docker."""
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
WRAPPER = Path(os.environ.get("JUNTO_WRAPPER_UNDER_TEST", TOOLS / "linux/within-limits.sh"))
GIB = 1024 * 1024
DAY = 86400

# Runs volumes.py as python3 does in the build container. Its disk has FAKE_DISK_GIB less the files
# of both volume directories free, or an error when it is "unreadable" or after FAKE_FREE_FAILS_AFTER
# readings. FAKE_RENAME_FAILS makes each rename fail as on a full disk, FAKE_UNFORESEEN makes the
# reading of a record raise an error that volumes.py does not expect, FAKE_MEASURE_FAILS makes the
# measurement of the directory that it names fail, FAKE_REMOVAL_RELEASE makes each removal wait
# after its renames until the file that it names exists, and FAKE_KILLED kills the program there.
# FAKE_MARKS/removing marks the start of a removal, and FAKE_MARKS/removed-<FAKE_RUN> marks that the
# run FAKE_RUN has ended its removal and goes on to the shared lock.
LAUNCHER = r'''import errno, os, signal, sys, time
program = sys.argv[1]
sys.argv = sys.argv[1:]
sys.path.insert(0, os.path.dirname(program))
import volumes
disk, readings = os.environ.get("FAKE_DISK_GIB"), []
measured = volumes.size_kib
def free_kib(path):
    readings.append(path)
    failing = os.environ.get("FAKE_FREE_FAILS_AFTER")
    if disk == "unreadable" or failing and len(readings) > int(failing):
        raise OSError(errno.EIO, "Input/output error")
    return int(float(disk) * volumes.GIB) - sum(measured(top) for top in os.environ["FAKE_TOPS"].split(":"))
if disk:
    volumes.free_kib = free_kib
    volumes.written = lambda top: None
if os.environ.get("FAKE_RENAME_FAILS"):
    def rename(old, new):
        raise OSError(errno.ENOSPC, "No space left on device", old)
    os.rename = rename
if os.environ.get("FAKE_UNFORESEEN"):
    def recorded(top):
        return 1 // 0
    volumes.recorded = recorded
if os.environ.get("FAKE_MEASURE_FAILS"):
    def size_kib(top):
        if top == os.environ["FAKE_MEASURE_FAILS"]:
            raise OSError(errno.EIO, "Input/output error", top)
        return measured(top)
    volumes.size_kib = size_kib
durable = volumes.durable
marks = os.environ.get("FAKE_MARKS", "")
def slow(directory):
    durable(directory)
    open(os.path.join(marks, "removing"), "w").close()
    if os.environ.get("FAKE_KILLED"):
        os.kill(os.getpid(), signal.SIGKILL)
    while os.environ.get("FAKE_REMOVAL_RELEASE") and not os.path.exists(os.environ["FAKE_REMOVAL_RELEASE"]):
        time.sleep(0.02)
volumes.durable = slow
shared = volumes.shared
def marked(descriptor, names):
    if os.environ.get("FAKE_RUN"):
        open(os.path.join(marks, "removed-" + os.environ["FAKE_RUN"]), "w").close()
    shared(descriptor, names)
volumes.shared = marked
sys.exit(volumes.main(sys.argv[1:]))
'''


class Volumes:
    """A target and a Cargo directory, and the wrapper before a command, as in the build container."""

    def __init__(self, directory):
        self.root = Path(directory)
        self.target, self.cargo, self.marks = self.root / "target", self.root / "cargo", self.root / "marks"
        for path in (self.target, self.cargo, self.marks, self.root / "bin"):
            path.mkdir()
        (self.root / "launcher.py").write_text(LAUNCHER)
        python = self.root / "bin/python3"
        python.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{self.root / "launcher.py"}" "$@"\n')
        python.chmod(0o755)
        self.environment = dict(os.environ, PATH=f"{self.root / 'bin'}:{os.environ['PATH']}",
                                FAKE_TOPS=f"{self.target}:{self.cargo}", FAKE_MARKS=str(self.marks),
                                FAKE_DISK_GIB="1000", JUNTO_LINUX_VOLUME_SETTLE_SECONDS="0.5")
        self.processes = []

    def files(self, top, sizes):
        for path, size in dict(sizes).items():
            (top / path).parent.mkdir(parents=True, exist_ok=True)
            with open(top / path, "wb") as file:
                file.truncate(int(size * 1024 ** 3))

    def start(self, command=("true",), limits=(60, 8, 20), extra=None, **options):
        options.setdefault("stdout", subprocess.PIPE)
        options.setdefault("stderr", subprocess.PIPE)
        process = subprocess.Popen(
            ["sh", str(WRAPPER), str(self.target), "junto-linux-target", str(limits[0]), str(self.cargo),
             "junto-linux-cargo", str(limits[1]), str(limits[2]), "--", *command],
            env=dict(self.environment, **(extra or {})), text=True, start_new_session=True, **options)
        self.processes.append(process)
        return process

    def finish(self, process, timeout=60, **options):
        try:
            stdout, stderr = process.communicate(timeout=timeout, **options)
        finally:
            ended(process)
        return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)

    def run(self, command=("true",), limits=(60, 8, 20), extra=None):
        return self.finish(self.start(command, limits, extra))

    def can_lock(self, kind):
        descriptor = os.open(self.target, os.O_RDONLY)
        try:
            fcntl.flock(descriptor, kind | fcntl.LOCK_NB)
            return True
        except BlockingIOError:
            return False
        finally:
            os.close(descriptor)

    @contextlib.contextmanager
    def held(self, kind):
        """Another run that holds the lock of the volumes."""
        descriptor = os.open(self.target, os.O_RDONLY)
        try:
            fcntl.flock(descriptor, kind)
            yield
        finally:
            os.close(descriptor)

    def close(self):
        for process in self.processes:
            ended(process)
            for stream in (process.stdin, process.stdout, process.stderr):
                if stream:
                    stream.close()


def ended(process):
    """The kernel ends every process of a container with its process 1."""
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            break
        process.poll()
        time.sleep(0.02)
    process.wait()


def waited(path, seconds=30):
    deadline = time.monotonic() + seconds
    while not Path(path).exists():
        if time.monotonic() > deadline:
            raise AssertionError(f"{path} did not appear")
        time.sleep(0.02)


def read_until(process, text):
    """Reads the standard error of a running process until a line that holds `text`, or to its end."""
    read = ""
    while text not in read:
        line = process.stderr.readline()
        if not line:
            break
        read += line
    return read


def files(top):
    return sorted(str(path.relative_to(top)) for path in Path(top).rglob("*") if path.is_file())


TARGET = {"debug/.fingerprint/unit-1/lib-unit": 0, "debug/deps/libunit-1.rlib": 10,
          "debug/incremental/unit-1/s-1/query-cache.bin": 0}


class Case(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="junto-linux-volumes-")
        self.volumes = Volumes(self.directory.name)
        self.ran = self.volumes.marks / "ran"

    def tearDown(self):
        self.volumes.close()
        self.directory.cleanup()

    def command(self, script="", wait=False):
        """A command that marks that it ran, runs `script`, and with `wait` runs until FAKE_MARKS/release."""
        loop = f'while [ ! -e "{self.volumes.marks}/release" ]; do sleep 0.02; done; ' if wait else ""
        return ["sh", "-c", f'touch "{self.ran}"; {script} {loop}']

    def release(self):
        (self.volumes.marks / "release").touch()


class Limits(Case):
    def test_a_volume_below_its_limit_keeps_its_files(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.ran.exists())
        self.assertEqual(files(self.volumes.target), sorted([*TARGET, ".junto-linux-size"]))
        self.assertRegex(result.stderr, r"Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, measured in \S+ s\n")
        self.assertRegex(result.stderr, r"Volume junto-linux-cargo: 0.0 GiB of its limit of 8.0 GiB, measured in \S+ s\n")
        self.assertEqual(result.stdout, "")

    def test_above_its_limit_the_incremental_directories_go_first_and_the_rest_stays_when_that_is_enough(self):
        self.volumes.files(self.volumes.target, {"debug/deps/libunit-1.rlib": 0.5,
                                                 "debug/incremental/unit-1/s-1/query-cache.bin": 5,
                                                 "x86_64-unknown-linux-gnu/debug/incremental/a/b": 1})
        result = self.volumes.run(self.command(), limits=(1, 8, 20))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files(self.volumes.target), [".junto-linux-size", "debug/deps/libunit-1.rlib"])
        self.assertIn("Volume junto-linux-target: above its limit of 1.0 GiB; removing its incremental directories",
                      result.stderr)
        self.assertRegex(result.stderr, r"Volume junto-linux-target: 0.5 GiB without its incremental directories")
        self.assertNotIn("emptying", result.stderr)
        self.assertTrue(self.ran.exists())

    def test_a_volume_still_above_its_limit_is_emptied(self):
        self.volumes.files(self.volumes.target, TARGET)
        self.volumes.files(self.volumes.cargo, {"registry/cache/index/crate-1.crate": 9})
        result = self.volumes.run(self.command(), limits=(2, 8, 20))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files(self.volumes.target), [".junto-linux-size"])
        self.assertEqual(files(self.volumes.cargo), [".junto-linux-size"])
        self.assertIn("Volume junto-linux-target: 10.0 GiB, above its limit of 2.0 GiB; emptying it", result.stderr)
        self.assertIn("Volume junto-linux-cargo: 9.0 GiB, above its limit of 8.0 GiB; emptying it", result.stderr)
        self.assertRegex(result.stderr, r"Volume junto-linux-target: emptied in \S+ s, 0.0 GiB left")
        self.assertTrue(self.ran.exists())

    def test_an_unchanged_volume_is_not_measured_again_also_when_a_file_is_rewritten_in_place(self):
        self.volumes.files(self.volumes.target, TARGET)
        self.assertEqual(self.volumes.run().returncode, 0)
        with open(self.volumes.target / "debug/.fingerprint/unit-1/lib-unit", "w") as file:
            file.write("rewritten in place")
        result = self.volumes.run(self.command())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stderr, r"Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, as measured at "
                                        r"\S+Z; not measured again\n")
        self.volumes.files(self.volumes.target, {"debug/deps/libunit-2.rlib": 1})
        result = self.volumes.run(self.command())
        self.assertRegex(result.stderr, r"Volume junto-linux-target: 11.0 GiB of its limit of 60.0 GiB, measured in")

    def test_a_file_added_at_the_top_is_a_change_and_the_record_written_there_is_not(self):
        unchanged = r"Volume junto-linux-{}: {} GiB of its limit of \S+ GiB, as measured at \S+Z; not measured again\n"
        self.volumes.files(self.volumes.target, TARGET)
        self.assertRegex(self.volumes.run().stderr, r"Volume junto-linux-target: 10.0 GiB of its limit of 60.0 GiB, measured in")
        result = self.volumes.run()
        self.assertRegex(result.stderr, unchanged.format("target", "10.0"))
        self.assertRegex(result.stderr, unchanged.format("cargo", "0.0"))
        self.volumes.files(self.volumes.target, {"top-file": 1})
        self.assertRegex(self.volumes.run().stderr, r"Volume junto-linux-target: 11.0 GiB of its limit of 60.0 GiB, measured in")
        self.assertRegex(self.volumes.run().stderr, unchanged.format("target", "11.0"))
        self.assertIn("emptying it", self.volumes.run(limits=(2, 8, 20)).stderr)
        result = self.volumes.run(limits=(2, 8, 20))
        self.assertRegex(result.stderr, unchanged.format("target", "0.0"))
        self.assertRegex(result.stderr, unchanged.format("cargo", "0.0"))

    def test_leftovers_of_an_interrupted_removal_are_removed_with_a_line(self):
        self.volumes.files(self.volumes.target, {f"debug/{volumes.REMOVING}7-0/deps/a": 1, "debug/deps/b": 1})
        result = self.volumes.run(self.command())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Volume junto-linux-target: removing debug/{volumes.REMOVING}7-0, left by an interrupted removal",
                      result.stderr)
        self.assertEqual(files(self.volumes.target), [".junto-linux-size", "debug/deps/b"])

    def test_a_record_written_in_part_is_no_size_and_the_volume_is_measured_again(self):
        self.volumes.files(self.volumes.target, TARGET)
        (self.volumes.target / volumes.RECORD).write_text('{"kib": 1')
        result = self.volumes.run(self.command(), limits=(2, 8, 20))
        self.assertIn("Volume junto-linux-target: 10.0 GiB, above its limit of 2.0 GiB; emptying it", result.stderr)

    def test_a_record_that_cannot_be_written_gives_a_warning_and_the_limit_and_the_level_still_hold(self):
        self.volumes.files(self.volumes.target, TARGET)
        (self.volumes.target / volumes.RECORD).mkdir()
        (self.volumes.cargo / volumes.RECORD).mkdir()
        result = self.volumes.run(self.command(), limits=(60, 8, 1000), extra={"FAKE_DISK_GIB": "995"})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertRegex(result.stderr, rf"warning: \S+/cargo/{volumes.RECORD} was not written")
        self.assertIn("emptying the volume junto-linux-target", result.stderr)
        self.assertRegex(result.stderr, r"The build does not start: the disk of the Docker volumes has \S+ GiB free, "
                                        r"below the level of 1000.0 GiB \(JUNTO_LINUX_FREE_GIB\)\n$")
        self.assertFalse(self.ran.exists())


class Lock(Case):
    def test_a_second_run_during_a_command_measures_and_removes_nothing_and_starts(self):
        first = self.volumes.start(self.command(wait=True))
        waited(self.ran)
        self.ran.unlink()
        self.volumes.files(self.volumes.target, TARGET)
        second = self.volumes.run(self.command(), limits=(1, 1, 20))
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertTrue(self.ran.exists())
        self.assertEqual(second.stderr.splitlines()[0],
                         "Volumes junto-linux-target and junto-linux-cargo: used by another run; nothing is measured or removed")
        self.assertNotIn("Volume junto-linux-target:", second.stderr)
        self.assertEqual(files(self.volumes.target), sorted([*TARGET, ".junto-linux-size"]))
        self.release()
        self.assertEqual(self.volumes.finish(first).returncode, 0)

    def test_a_run_waits_until_the_removal_of_another_run_has_ended_and_then_starts(self):
        self.volumes.files(self.volumes.target, TARGET)
        release = self.volumes.marks / "release-removal"
        first = self.volumes.start(self.command(), limits=(2, 8, 20),
                                   extra={"FAKE_RUN": "first", "FAKE_REMOVAL_RELEASE": str(release)})
        waited(self.volumes.marks / "removing")
        started = self.volumes.marks / "started"
        second = self.volumes.start(["sh", "-c", f'touch "{started}"; [ -e "{self.volumes.marks}/removed-first" ] && '
                                                 f'touch "{self.volumes.marks}/after"'], extra={"FAKE_RUN": "second"})
        waiting = "Volumes junto-linux-target and junto-linux-cargo: waiting until the removal of another run has ended"
        stderr = read_until(second, waiting)
        time.sleep(1)
        self.assertFalse(started.exists(), stderr)
        self.assertIsNone(second.poll(), stderr)
        release.touch()
        stderr += second.stderr.read()
        self.assertEqual(second.wait(timeout=60), 0, stderr)
        self.assertTrue((self.volumes.marks / "after").exists(), stderr)
        self.assertIn("used by another run; nothing is measured or removed", stderr)
        self.assertIn(waiting, stderr)
        self.assertEqual(self.volumes.finish(first).returncode, 0)

    def test_the_wait_for_the_removal_of_another_run_ends_at_its_limit_and_the_build_does_not_start(self):
        with self.volumes.held(fcntl.LOCK_EX):
            began = time.monotonic()
            result = self.volumes.run(self.command(), extra={"JUNTO_LINUX_VOLUME_WAIT_SECONDS": "1"})
            took = time.monotonic() - began
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertFalse(self.ran.exists())
        self.assertLess(took, 10)
        self.assertTrue(result.stderr.endswith(
            "The build does not start: another run removed files from the volumes junto-linux-target and "
            "junto-linux-cargo for more than 1 s\n"), result.stderr)

    def test_the_lock_is_shared_during_the_command_and_held_until_the_holder_and_the_command_have_ended(self):
        process = self.volumes.start(self.command(wait=True))
        waited(self.ran)
        self.assertFalse(self.volumes.can_lock(fcntl.LOCK_EX))
        self.assertTrue(self.volumes.can_lock(fcntl.LOCK_SH))
        self.release()
        self.assertEqual(process.wait(timeout=30), 0)
        holders = [int(pid) for pid in subprocess.run(["pgrep", "-g", str(process.pid)], capture_output=True,
                                                      text=True).stdout.split()]
        self.assertEqual(len(holders), 1, holders)
        self.assertEqual(Path(f"/proc/{holders[0]}/cmdline").read_bytes(), b"sleep\0infinity\0")
        self.assertFalse(self.volumes.can_lock(fcntl.LOCK_EX))
        ended(process)
        self.assertTrue(self.volumes.can_lock(fcntl.LOCK_EX))

    def test_the_lock_is_free_after_a_kill_of_the_container_during_the_command(self):
        process = self.volumes.start(self.command(wait=True))
        waited(self.ran)
        self.assertFalse(self.volumes.can_lock(fcntl.LOCK_EX))
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        time.sleep(0.1)
        self.assertTrue(self.volumes.can_lock(fcntl.LOCK_EX))

    def test_a_command_that_removes_every_entry_of_the_target_still_keeps_the_lock(self):
        self.volumes.files(self.volumes.target, TARGET)
        first = self.volumes.start(self.command(f'rm -rf "{self.volumes.target}"/* "{self.volumes.target}"/.[!.]*; '
                                                f'touch "{self.volumes.marks}/removed-all";', wait=True))
        waited(self.volumes.marks / "removed-all")
        self.assertEqual(os.listdir(self.volumes.target), [])
        self.assertFalse(self.volumes.can_lock(fcntl.LOCK_EX))
        second = self.volumes.run(["true"])
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("used by another run; nothing is measured or removed", second.stderr)
        self.release()
        self.volumes.finish(first)


class FreeSpace(Case):
    def test_too_little_free_space_empties_the_target_and_the_build_starts_when_that_is_enough(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "25"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Free space of the Docker volumes: 15.0 GiB, below the level of 20.0 GiB; emptying the volume "
                      "junto-linux-target", result.stderr)
        self.assertIn("Free space of the Docker volumes: 25.0 GiB; the build needs 20.0 GiB", result.stderr)
        self.assertEqual(files(self.volumes.target), [".junto-linux-size"])
        self.assertTrue(self.ran.exists())

    def test_too_little_free_space_after_emptying_the_target_does_not_start_the_build(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "15"})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertTrue(result.stderr.endswith("The build does not start: the disk of the Docker volumes has 15.0 GiB "
                                               "free, below the level of 20.0 GiB (JUNTO_LINUX_FREE_GIB)\n"), result.stderr)
        self.assertEqual(files(self.volumes.target), [".junto-linux-size"])
        self.assertFalse(self.ran.exists())

    def test_a_fault_at_a_rename_after_a_low_reading_does_not_start_the_build(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "25", "FAKE_RENAME_FAILS": "1"})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertRegex(result.stderr, r"warning: the volumes junto-linux-target and junto-linux-cargo were not kept "
                                        r"within their limits: OSError: \[Errno 28\] No space left on device")
        self.assertIn("The build does not start: the disk of the Docker volumes has 15.0 GiB free", result.stderr)
        self.assertFalse(self.ran.exists())

    def test_a_fault_while_the_cargo_volume_is_measured_still_empties_the_target_on_too_little_free_space(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "25",
                                                         "FAKE_MEASURE_FAILS": str(self.volumes.cargo)})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stderr, r"warning: the volumes junto-linux-target and junto-linux-cargo were not kept "
                                        r"within their limits: OSError: \[Errno 5\] Input/output error")
        self.assertIn("Free space of the Docker volumes: 15.0 GiB, below the level of 20.0 GiB; emptying the volume "
                      "junto-linux-target", result.stderr)
        self.assertIn("Free space of the Docker volumes: 25.0 GiB; the build needs 20.0 GiB", result.stderr)
        self.assertEqual(files(self.volumes.target), [".junto-linux-size"])
        self.assertTrue(self.ran.exists())

    def test_a_low_reading_that_cannot_be_read_again_does_not_start_the_build(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "25", "FAKE_FREE_FAILS_AFTER": "1"})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("warning: the free space of the Docker volumes could not be read", result.stderr)
        self.assertIn("The build does not start: the disk of the Docker volumes has 15.0 GiB free", result.stderr)
        self.assertFalse(self.ran.exists())

    def test_free_space_that_cannot_be_read_gives_a_warning_and_the_build_starts(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "unreadable"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the free space of the Docker volumes was never read; the build starts", result.stderr)
        self.assertEqual(files(self.volumes.target), sorted([*TARGET, ".junto-linux-size"]))
        self.assertTrue(self.ran.exists())

    def test_too_little_free_space_while_another_run_uses_the_volumes_removes_nothing_and_does_not_start(self):
        self.volumes.files(self.volumes.target, TARGET)
        with self.volumes.held(fcntl.LOCK_SH):
            result = self.volumes.run(self.command(), extra={"FAKE_DISK_GIB": "25"})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("used by another run; nothing is measured or removed", result.stderr)
        self.assertIn("The build does not start: the disk of the Docker volumes has 15.0 GiB free", result.stderr)
        self.assertEqual(files(self.volumes.target), sorted(TARGET))
        self.assertFalse(self.ran.exists())

    def test_an_unforeseen_fault_gives_a_warning_and_the_lock_and_the_free_space_decide(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), extra={"FAKE_UNFORESEEN": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the volumes junto-linux-target and junto-linux-cargo were not kept within their limits: "
                      "ZeroDivisionError", result.stderr)
        self.assertTrue(self.ran.exists())
        result = self.volumes.run(self.command(), extra={"FAKE_UNFORESEEN": "1", "FAKE_DISK_GIB": "15"})
        self.assertEqual(result.returncode, 75, result.stderr)


class Check(Case):
    def test_a_check_that_was_killed_does_not_start_the_build_and_frees_the_lock(self):
        self.volumes.files(self.volumes.target, TARGET)
        result = self.volumes.run(self.command(), limits=(2, 8, 20), extra={"FAKE_KILLED": "1"})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertTrue(result.stderr.endswith("The build does not start: the check of the volumes ended with status 137\n"),
                        result.stderr)
        self.assertFalse(self.ran.exists())
        self.assertTrue(self.volumes.can_lock(fcntl.LOCK_EX))

    def test_a_check_that_cannot_start_does_not_start_the_build(self):
        # A PATH without python3.
        tools = self.volumes.root / "tools"
        tools.mkdir()
        for name in ("sh", "dirname", "sleep", "touch"):
            (tools / name).symlink_to(shutil.which(name))
        result = self.volumes.run(self.command(), extra={"PATH": str(tools)})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertTrue(result.stderr.endswith("The build does not start: the check of the volumes ended with status 127\n"),
                        result.stderr)
        self.assertFalse(self.ran.exists())

    def test_a_holder_of_the_lock_that_cannot_start_does_not_start_the_build(self):
        # A PATH without sleep.
        tools = self.volumes.root / "tools"
        tools.mkdir()
        for name in ("sh", "dirname", "touch"):
            (tools / name).symlink_to(shutil.which(name))
        (tools / "python3").symlink_to(self.volumes.root / "bin/python3")
        result = self.volumes.run(self.command(), extra={"PATH": str(tools)})
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertRegex(result.stderr.splitlines()[-1],
                         r"^The build does not start: the process that holds the lock of the volumes junto-linux-target "
                         r"and junto-linux-cargo did not start: .*sleep")
        self.assertFalse(self.ran.exists())
        self.assertTrue(self.volumes.can_lock(fcntl.LOCK_EX))

    def test_a_target_that_cannot_be_opened_does_not_start_the_build(self):
        self.volumes.target.rmdir()
        result = self.volumes.run(self.command())
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("The build does not start:", result.stderr.splitlines()[-1])
        self.assertFalse(self.ran.exists())


class Command(Case):
    """The command sees what it sees without the wrapper. In the build container the command after
    the wrapper is run-as-user.sh, a shell script, so the comparison is with the same shell that runs
    the command at once."""

    def both(self, command, stdin=None, **options):
        def state():
            signal.signal(signal.SIGHUP, signal.SIG_IGN)
            signal.signal(signal.SIGUSR1, signal.SIG_IGN)
            signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGUSR2})

        results = []
        for wrapped in (False, True):
            if wrapped:
                process = self.volumes.start(command, stdin=subprocess.PIPE, preexec_fn=state, **options)
            else:
                process = subprocess.Popen(["sh", "-c", 'exec "$@"', "sh", *command], env=self.volumes.environment,
                                           stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           text=True, start_new_session=True, preexec_fn=state, **options)
                self.volumes.processes.append(process)
            result = self.volumes.finish(process, input=stdin)
            results.append((result.returncode, result.stdout, process.pid))
        return results

    def test_the_command_gets_its_arguments_environment_descriptors_signal_state_input_and_process(self):
        reading, writing = os.pipe()
        self.addCleanup(os.close, reading)
        self.addCleanup(os.close, writing)
        probe = ("printf '<%s>' \"$@\"; echo; env | sort; ls /proc/self/fd; grep -E '^Sig(Blk|Ign|Cgt)' /proc/self/status; "
                 "cat; echo; echo \"pid $$\"")
        direct, wrapped = self.both(["sh", "-c", probe, "probe", "a", "b c", "", "--", "$HOME"], stdin="input line",
                                    pass_fds=(writing,))
        self.assertEqual(direct[1].replace(f"pid {direct[2]}", "pid"), wrapped[1].replace(f"pid {wrapped[2]}", "pid"))
        self.assertIn("<a><b c><><--><$HOME>", wrapped[1])
        self.assertIn(f"\n{writing}\n", wrapped[1])
        self.assertIn("SigIgn:\t0000000000000201", wrapped[1])
        self.assertIn("input line", wrapped[1])
        self.assertIn(f"pid {wrapped[2]}\n", wrapped[1])

    def test_the_command_gives_its_exit_status(self):
        self.assertEqual([result[0] for result in self.both(["sh", "-c", "exit 7"])], [7, 7])
        self.assertEqual([result[0] for result in self.both(["sh", "-c", "kill -TERM $$"])], [-15, -15])


# The stand-in for docker of run.sh and of the sweep. It keeps its networks, volumes and images in
# FAKE_ROOT/state.json and writes each command as a JSON list to FAKE_ROOT/commands. A volume in
# FAKE_VOLUMES_IN_USE is refused as Docker refuses a volume that a container uses. `volume inspect`
# sets the time of the file FAKE_INSPECT_TOUCHES to now, as a run that starts during the look, and
# gives a time that cannot be read with FAKE_INSPECT_GARBAGE. A command that starts with the words of
# FAKE_HOLD writes FAKE_ROOT/held and waits until FAKE_ROOT/release exists, and FAKE_IMAGE_RM_FAILS
# makes Docker refuse `image rm`.
DOCKER = r'''#!/usr/bin/env python3
import fcntl, json, os, sys, time
from pathlib import Path
root = Path(os.environ["FAKE_ROOT"])
arguments = sys.argv[1:]
with open(root / "commands", "a") as file:
    file.write(json.dumps(arguments) + "\n")
if os.environ.get("FAKE_HOLD") and arguments[:2] == os.environ["FAKE_HOLD"].split():
    (root / "held").touch()
    while not (root / "release").exists():
        time.sleep(0.02)
lock = open(root / "state.lock", "a")
fcntl.flock(lock, fcntl.LOCK_EX)
state = json.loads((root / "state.json").read_text())
def save():
    (root / "state.json").write_text(json.dumps(state))
command, sub = arguments[0], (arguments[1:2] or [""])[0]
if command == "info":
    print(16)
elif command == "container" and sub == "inspect":
    sys.exit(1)
elif command == "network" and sub == "inspect":
    sys.exit(0 if arguments[2] in state["networks"] else 1)
elif command == "network" and sub == "create":
    state["networks"].append(arguments[2])
    save()
elif command == "network" and sub == "rm":
    state["networks"].remove(arguments[2]) if arguments[2] in state["networks"] else None
    save()
elif command == "image" and sub == "inspect":
    print(os.environ["IMAGE_INPUTS"])
elif command == "volume" and sub == "create":
    labels = dict(value.partition("=")[::2] for option, value in zip(arguments, arguments[1:]) if option == "--label")
    state["volumes"].setdefault(arguments[-1], {"labels": labels, "created": "2026-01-01T00:00:00Z"})
    save()
elif command == "volume" and sub == "ls":
    key = arguments[arguments.index("--filter") + 1].split("=", 1)[1] if "--filter" in arguments else None
    for name, data in state["volumes"].items():
        if key is None or key in data["labels"]:
            print(f"{name}\t{data['labels'].get(key or 'junto-linux-volume', '')}")
elif command == "volume" and sub == "inspect":
    if os.environ.get("FAKE_INSPECT_TOUCHES"):
        os.utime(os.environ["FAKE_INSPECT_TOUCHES"])
    for name in arguments[4:]:
        print(f"{name}\t{'yesterday' if os.environ.get('FAKE_INSPECT_GARBAGE') else state['volumes'][name]['created']}")
elif command == "volume" and sub == "rm":
    if arguments[2] in os.environ.get("FAKE_VOLUMES_IN_USE", "").split(","):
        print(f"Error response from daemon: remove {arguments[2]}: volume is in use - [abc]", file=sys.stderr)
        sys.exit(1)
    del state["volumes"][arguments[2]]
    save()
elif command == "image" and sub == "ls":
    label = arguments[arguments.index("--filter") + 1].split("=", 1)[1]
    print("\n".join(image["id"] for image in state["images"] if image["label"] == label))
elif command == "image" and sub == "rm" and os.environ.get("FAKE_IMAGE_RM_FAILS"):
    print("Error response from daemon: conflict: unable to delete image (must be forced)", file=sys.stderr)
    sys.exit(1)
elif command == "image" and sub == "rm":
    state["images"] = [image for image in state["images"] if image["id"] not in arguments[3:]]
    save()
elif command == "run":
    sys.exit(int(os.environ.get("FAKE_BUILD_STATUS", "0")))
'''


class Machine:
    """A checkout with the runner, the stand-in for docker, and a directory of last runs."""

    def __init__(self, directory):
        self.root = Path(directory)
        self.linux = self.root / "checkout/tools/linux"
        self.linux.mkdir(parents=True)
        for name in ("run.sh", "volumes.py", "within-limits.sh", "build_jobs.py", "cpu_sets.py", "image_inputs.py",
                     "Dockerfile"):
            source = Path(os.environ.get("JUNTO_RUNNER_UNDER_TEST", TOOLS / "linux/run.sh")) if name == "run.sh" \
                else TOOLS / "linux" / name
            shutil.copy(source, self.linux / name)
        (self.root / "checkout/deploy").mkdir()
        shutil.copy(TOOLS.parent / "deploy/livekit-common.yaml", self.root / "checkout/deploy/livekit-common.yaml")
        (self.root / "bin").mkdir()
        (self.root / "bin/docker").write_text(DOCKER)
        (self.root / "bin/docker").chmod(0o755)
        self.state_home = self.root / "state"
        self.last_runs = self.state_home / "junto-linux"
        (self.root / "state.json").write_text(json.dumps({"volumes": {}, "images": [], "networks": []}))
        self.environment = {name: value for name, value in os.environ.items() if not name.startswith("JUNTO_")}
        self.environment.update(PATH=f"{self.root / 'bin'}:{os.environ['PATH']}", FAKE_ROOT=str(self.root),
                                XDG_STATE_HOME=str(self.state_home), JUNTO_LINUX_SERVICES="none",
                                JUNTO_LINUX_CPUS="4", JUNTO_LINUX_MEMORY="6g", JUNTO_LINUX_CPU_FIRST="8")
        self.user = (1000, 1000) if os.getuid() == 0 else (os.getuid(), os.getgid())
        self.inputs()

    def inputs(self):
        """The image of the stand-in has the inputs of the files of the checkout."""
        self.environment["IMAGE_INPUTS"] = image_inputs.key(self.linux, [
            f"BUILD_UID={self.user[0]}", f"BUILD_GID={self.user[1]}", "JUNTO_LINUX_IMAGE=junto-linux"])

    def state(self):
        return json.loads((self.root / "state.json").read_text())

    def change(self, function):
        state = self.state()
        function(state)
        (self.root / "state.json").write_text(json.dumps(state))

    def prefix(self, prefix, created_days, last_run_days=None, labelled=True):
        created = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - created_days * DAY))
        labels = {"junto-linux-volume": prefix} if labelled else {}

        def add(state):
            for kind in ("target", "cargo"):
                state["volumes"][f"{prefix}-{kind}"] = {"labels": labels, "created": created}
            state["images"] += [{"id": f"sha256:{prefix}-{number}", "label": f"junto-linux-image={prefix}"}
                                for number in (1, 2)]
        self.change(add)
        if last_run_days is not None:
            self.last_runs.mkdir(parents=True, exist_ok=True)
            (self.last_runs / prefix).touch()
            moment = time.time() - last_run_days * DAY
            os.utime(self.last_runs / prefix, (moment, moment))

    def commands(self):
        path = self.root / "commands"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def run(self, extra=None):
        return subprocess.run(["/bin/sh", str(self.linux / "run.sh"), "cargo", "build"], capture_output=True, text=True,
                              env=dict(self.environment, **(extra or {})), timeout=120)

    def sweep(self, prefix="junto-linux", days=7, extra=None):
        return subprocess.run([sys.executable, str(self.linux / "volumes.py"), "unused", prefix, str(days)],
                              capture_output=True, text=True, env=dict(self.environment, **(extra or {})), timeout=60)

    def start_sweep(self, prefix, extra=None):
        return subprocess.Popen([sys.executable, str(self.linux / "volumes.py"), "unused", prefix, "7"],
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
                                env=dict(self.environment, **(extra or {})))


class Runner(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="junto-linux-runner-")
        self.machine = Machine(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def test_without_the_check_the_docker_commands_are_those_of_the_runner_without_limits(self):
        result = self.machine.run({"JUNTO_LINUX_VOLUME_CHECK": "none"})
        self.assertEqual(result.returncode, 0, result.stderr)
        uid, gid = self.machine.user
        root = self.machine.root / "checkout"
        self.assertEqual(self.machine.commands(), [
            ["info", "--format", "{{.NCPU}}"],
            ["container", "inspect", "junto-linux-build"],
            ["container", "inspect", "junto-linux-postgres"],
            ["container", "inspect", "junto-linux-livekit"],
            ["container", "inspect", "junto-linux-control"],
            ["network", "inspect", "junto-linux-tests"],
            ["image", "inspect", "--format", '{{index .Config.Labels "junto-linux-inputs"}}', "junto-linux-build:1"],
            ["volume", "create", "junto-linux-cargo"],
            ["volume", "create", "junto-linux-target"],
            ["network", "create", "junto-linux-tests"],
            ["run", "--name", "junto-linux-build", "--user", "0", "--network", "junto-linux-tests", "--memory", "6g",
             "--memory-swap", "6g", "--cpuset-cpus", "8-11", "--shm-size", "512m",
             "--mount", f"type=bind,src={root},dst=/src",
             "--mount", "type=volume,src=junto-linux-cargo,dst=/usr/local/cargo/registry",
             "--mount", "type=volume,src=junto-linux-target,dst=/target",
             "--mount", "type=volume,src=junto-linux-target,dst=/src/spikes/test-participant/target",
             "-e", "CARGO_BUILD_JOBS=1", "-e", "CARGO_TARGET_DIR=/target", "-e", "CARGO_INCREMENTAL",
             "-e", "CARGO_TERM_COLOR", "-e", "JUNTO_UPDATE_SOURCE", "-e", "SOURCE_DATE_EPOCH", "-e", "JUNTO_CI_TOOLS",
             "-e", "JUNTO_TEST_DATABASE_URL=postgres://postgres@postgres/postgres",
             "-e", "JUNTO_TEST_LIVEKIT_API_URL=http://livekit:7880", "-e", "JUNTO_TEST_LIVEKIT_URL=ws://livekit:7880",
             "-e", "JUNTO_TEST_LIVEKIT_API_KEY=devkey", "-e", "JUNTO_TEST_LIVEKIT_API_SECRET=secret",
             "-e", "JUNTO_TEST_LIVEKIT_CONTAINER=junto-linux-livekit", "-e", "JUNTO_TEST_WEBHOOK_ADDRESS=0.0.0.0:17890",
             "-e", "JUNTO_TEST_VIRTUAL_AUDIO=1", "-e", "TZ=UTC", "-e", "JUNTO_LINUX_SERVICES=none",
             "junto-linux-build:1", "/opt/junto-linux/run-as-user.sh", str(uid), str(gid),
             *(["/src"] if os.getuid() == 0 else []), "/target", "/usr/local/cargo/registry", "--",
             "/opt/junto-linux/session.sh", "cargo", "build"],
            ["rm", "-f", "-v", "junto-linux-build"],
            ["network", "rm", "junto-linux-tests"],
        ])
        build = self.machine.commands()[10]
        self.assertEqual(build[build.index("junto-linux-build:1") + 1], "/opt/junto-linux/run-as-user.sh")
        self.assertFalse(self.machine.last_runs.exists())

    def test_with_the_check_the_wrapper_with_its_values_comes_before_the_command(self):
        result = self.machine.run({"JUNTO_LINUX_TARGET_LIMIT_GIB": "12", "JUNTO_LINUX_CARGO_LIMIT_GIB": "3",
                                   "JUNTO_LINUX_FREE_GIB": "40", "FAKE_BUILD_STATUS": "75"})
        self.assertEqual(result.returncode, 75, result.stderr)
        uid, gid = self.machine.user
        build = next(command for command in self.machine.commands() if command[:1] == ["run"])
        self.assertEqual(build[build.index("junto-linux-build:1") + 1:], [
            "/opt/junto-linux/within-limits.sh", "/target", "junto-linux-target", "12", "/usr/local/cargo/registry",
            "junto-linux-cargo", "3", "40", "--", "/opt/junto-linux/run-as-user.sh", str(uid), str(gid),
            *(["/src"] if os.getuid() == 0 else []), "/target", "/usr/local/cargo/registry", "--",
            "/opt/junto-linux/session.sh", "cargo", "build"])
        self.assertIn(["volume", "create", "--label", "junto-linux-volume=junto-linux", "junto-linux-target"],
                      self.machine.commands())
        self.assertIn(["volume", "create", "--label", "junto-linux-volume=junto-linux", "junto-linux-cargo"],
                      self.machine.commands())
        self.assertTrue((self.machine.last_runs / "junto-linux").is_file())
        self.assertLess(time.time() - (self.machine.last_runs / "junto-linux").stat().st_mtime, 60)
        # The sweep comes after the look at the existing names and before the image step.
        verbs = [command[:2] for command in self.machine.commands()]
        self.assertLess(verbs.index(["network", "inspect"]), verbs.index(["volume", "ls"]))
        self.assertLess(verbs.index(["volume", "ls"]), verbs.index(["image", "inspect"]))
        self.assertFalse([command for command in self.machine.commands()
                          if command[:1] in (["ps"], ["create"], ["start"])])

    def test_the_defaults_of_the_limits_and_the_level(self):
        self.assertEqual(self.machine.run().returncode, 0)
        build = next(command for command in self.machine.commands() if command[:1] == ["run"])
        start = build.index("/opt/junto-linux/within-limits.sh")
        self.assertEqual(build[start + 3], "60")
        self.assertEqual(build[start + 6:start + 8], ["8", "20"])

    def test_a_wrong_setting_ends_the_run_with_status_2_and_its_name(self):
        for name, value in (("JUNTO_LINUX_TARGET_LIMIT_GIB", "0"), ("JUNTO_LINUX_CARGO_LIMIT_GIB", "1.5"),
                            ("JUNTO_LINUX_FREE_GIB", "-1"), ("JUNTO_LINUX_UNUSED_DAYS", "x"),
                            ("JUNTO_LINUX_VOLUME_CHECK", "some")):
            with self.subTest(name=name):
                result = self.machine.run({name: value})
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(name, result.stderr)
        self.assertEqual({command[0] for command in self.machine.commands()}, {"info"})

    def test_without_the_check_the_settings_of_the_limits_are_not_examined(self):
        result = self.machine.run({"JUNTO_LINUX_VOLUME_CHECK": "none", "JUNTO_LINUX_TARGET_LIMIT_GIB": "0",
                                   "JUNTO_LINUX_CARGO_LIMIT_GIB": "1.5", "JUNTO_LINUX_FREE_GIB": "-1",
                                   "JUNTO_LINUX_UNUSED_DAYS": "x"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue([command for command in self.machine.commands() if command[:1] == ["run"]])

    def test_a_fault_of_the_sweep_or_a_last_run_that_cannot_be_written_never_stops_the_build(self):
        self.machine.state_home.write_text("a file in place of a directory")
        self.machine.prefix("junto-linux-old", 30)
        result = self.machine.run({"FAKE_INSPECT_GARBAGE": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the time of this run of junto-linux was not written", result.stderr)
        self.assertTrue([command for command in self.machine.commands() if command[:1] == ["run"]])
        (self.machine.root / "commands").unlink()
        self.machine.state_home.unlink()
        self.machine.prefix("junto-linux-old", 30, last_run_days=30)
        result = self.machine.run({"FAKE_INSPECT_GARBAGE": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the volumes of unused prefixes were not removed: ValueError", result.stderr)
        self.assertTrue([command for command in self.machine.commands() if command[:1] == ["run"]])
        (self.machine.linux / "volumes.py").write_text("raise SystemExit(9)\n")
        self.machine.inputs()
        result = self.machine.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the volumes of unused prefixes were not examined", result.stderr)


class UnusedPrefixes(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="junto-linux-sweep-")
        self.machine = Machine(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def removed(self):
        return [command[2] for command in self.machine.commands() if command[:2] == ["volume", "rm"]]

    def test_only_an_old_labelled_prefix_with_a_file_of_its_last_run_goes_with_its_images_and_its_file(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        self.machine.prefix("junto-linux-recent", 30, last_run_days=2)
        self.machine.prefix("junto-linux-new", 1, last_run_days=30)
        self.machine.prefix("junto-linux-missing", 30)
        self.machine.prefix("junto-linux-unlabelled", 30, last_run_days=30, labelled=False)
        self.machine.prefix("junto-linux", 30, last_run_days=30)
        self.machine.change(lambda state: state["volumes"].__setitem__(
            "junto-linux-old-other", {"labels": {"junto-linux-volume": "junto-linux-old"}, "created": "2020-01-01T00:00:00Z"}))
        result = self.machine.sweep()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stderr, r"^Prefix junto-linux-old: no run since \S+; removed its volume junto-linux-old-cargo\n"
                                        r"Prefix junto-linux-old: no run since \S+; removed its volume junto-linux-old-target\n"
                                        r"Prefix junto-linux-old: removed its image chain of 2 images\n"
                                        r"Prefix junto-linux-unlabelled: its volumes junto-linux-unlabelled-cargo and "
                                        r"junto-linux-unlabelled-target are left; its images and its file stay\n$")
        self.assertEqual(self.removed(), ["junto-linux-old-cargo", "junto-linux-old-target"])
        self.assertFalse([image for image in self.machine.state()["images"] if "old" in image["id"]])
        self.assertEqual(len(self.machine.state()["images"]), 10)
        self.assertFalse((self.machine.last_runs / "junto-linux-old").exists())
        self.assertIn("junto-linux-old-other", self.machine.state()["volumes"])
        self.assertLess(time.time() - (self.machine.last_runs / "junto-linux").stat().st_mtime, 60)
        self.assertFalse([command for command in self.machine.commands() if "-f" in command or "--force" in command])

    def test_the_age_can_be_set(self):
        self.machine.prefix("junto-linux-check", 0, last_run_days=0.01)
        self.machine.change(lambda state: [data.__setitem__("created", "2026-01-01T00:00:00Z")
                                           for data in state["volumes"].values()])
        result = self.machine.sweep(days=0)
        self.assertEqual(self.removed(), ["junto-linux-check-cargo", "junto-linux-check-target"], result.stderr)

    def test_a_volume_that_docker_refuses_stays_with_a_line_and_the_images_and_the_file_stay(self):
        self.machine.prefix("junto-linux-used", 30, last_run_days=8)
        result = self.machine.sweep(extra={"FAKE_VOLUMES_IN_USE": "junto-linux-used-cargo"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stderr, r"Prefix junto-linux-used: no run since \S+; its volume junto-linux-used-cargo "
                                        r"stays: Error response from daemon: remove junto-linux-used-cargo: volume is in use")
        self.assertIn("junto-linux-used-cargo", self.machine.state()["volumes"])
        self.assertEqual(len(self.machine.state()["images"]), 2)
        self.assertTrue((self.machine.last_runs / "junto-linux-used").exists())

    def test_a_run_that_starts_between_the_look_and_the_removal_keeps_the_volumes(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        result = self.machine.sweep(extra={"FAKE_INSPECT_TOUCHES": str(self.machine.last_runs / "junto-linux-old")})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.removed(), [])
        self.assertIn("Prefix junto-linux-old: its last run changed during the look; its volume junto-linux-old-cargo stays",
                      result.stderr)
        self.assertEqual(len(self.machine.state()["images"]), 2)

    def test_a_run_that_starts_while_the_images_are_listed_keeps_the_images_and_the_file(self):
        for volumes in ("none left", "removed in the sweep"):
            with self.subTest(volumes=volumes):
                root = Path(self.directory.name) / volumes.replace(" ", "-")
                root.mkdir()
                machine = Machine(root)
                machine.prefix("junto-linux-old", 30, last_run_days=8)
                if volumes == "none left":
                    machine.change(lambda state: state["volumes"].clear())
                sweep = machine.start_sweep("junto-linux", {"FAKE_HOLD": "image ls"})
                self.addCleanup(sweep.kill)
                waited(machine.root / "held")
                os.utime(machine.last_runs / "junto-linux-old")
                (machine.root / "release").touch()
                stderr = sweep.stderr.read()
                sweep.stderr.close()
                self.assertEqual(sweep.wait(timeout=60), 0, stderr)
                removed = [command[2] for command in machine.commands() if command[:2] == ["volume", "rm"]]
                self.assertEqual(removed, [] if volumes == "none left" else
                                 ["junto-linux-old-cargo", "junto-linux-old-target"], stderr)
                self.assertEqual(len(machine.state()["images"]), 2, stderr)
                self.assertTrue((machine.last_runs / "junto-linux-old").exists(), stderr)
                self.assertIn("Prefix junto-linux-old: its last run changed during the look; its images and its file "
                              "stay", stderr)

    WAITING = "Unused prefixes: waiting until the sweep of another run has ended"

    def concurrent(self, hold, second_prefix):
        """A sweep held at the first command that starts with `hold`, and a second sweep started then."""
        first = self.machine.start_sweep("junto-linux", {"FAKE_HOLD": hold})
        self.addCleanup(first.kill)
        waited(self.machine.root / "held")
        second = self.machine.start_sweep(second_prefix)
        self.addCleanup(second.kill)
        stderr = read_until(second, self.WAITING)
        (self.machine.root / "release").touch()
        stderr += second.stderr.read()
        first_stderr = first.stderr.read()
        self.assertEqual(first.wait(timeout=60), 0, first_stderr)
        self.assertEqual(second.wait(timeout=60), 0, stderr)
        first.stderr.close()
        second.stderr.close()
        return first_stderr, stderr

    def test_two_sweeps_at_the_same_time_remove_each_volume_once_and_the_second_waits(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        first, second = self.concurrent("volume rm", "junto-linux-other")
        self.assertEqual(self.removed(), ["junto-linux-old-cargo", "junto-linux-old-target"], first + second)
        self.assertIn(self.WAITING, second)
        self.assertNotIn("stay", first + second)
        self.assertEqual(self.machine.state()["images"], [])
        self.assertEqual(sorted(os.listdir(self.machine.last_runs)), ["junto-linux", "junto-linux-other"])

    def test_a_run_of_a_prefix_that_comes_back_during_a_removal_waits_and_keeps_its_file(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        _, second = self.concurrent("image rm", "junto-linux-old")
        self.assertTrue((self.machine.last_runs / "junto-linux-old").exists(), second)
        self.assertLess(time.time() - (self.machine.last_runs / "junto-linux-old").stat().st_mtime, 60)
        self.assertIn(self.WAITING, second)

    def test_the_wait_for_another_sweep_ends_at_its_limit_the_file_is_written_and_nothing_is_swept(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        descriptor = os.open(self.machine.last_runs, os.O_RDONLY)
        self.addCleanup(os.close, descriptor)
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        began = time.monotonic()
        result = self.machine.sweep(extra={"JUNTO_LINUX_SWEEP_WAIT_SECONDS": "1"})
        self.assertLess(time.monotonic() - began, 10)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, f"{self.WAITING}\nwarning: another run swept the unused prefixes for more "
                                        "than 1 s; this run sweeps nothing\n")
        self.assertLess(time.time() - (self.machine.last_runs / "junto-linux").stat().st_mtime, 60)
        self.assertEqual(self.machine.commands(), [])
        self.assertEqual(len(self.machine.state()["volumes"]), 2)

    def test_images_that_docker_refuses_go_at_the_next_sweep_after_the_volumes_and_only_then_the_file(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        result = self.machine.sweep(extra={"FAKE_IMAGE_RM_FAILS": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.removed(), ["junto-linux-old-cargo", "junto-linux-old-target"])
        self.assertRegex(result.stderr, r"Prefix junto-linux-old: some images of its chain and its file stay: "
                                        r"Error response from daemon: conflict")
        self.assertEqual(len(self.machine.state()["images"]), 2)
        self.assertTrue((self.machine.last_runs / "junto-linux-old").exists())
        result = self.machine.sweep()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "Prefix junto-linux-old: removed its image chain of 2 images\n")
        self.assertEqual(self.removed(), ["junto-linux-old-cargo", "junto-linux-old-target"])
        self.assertEqual(self.machine.state()["images"], [])
        self.assertFalse((self.machine.last_runs / "junto-linux-old").exists())

    def test_with_an_unlabelled_volume_of_its_names_left_the_images_and_the_file_stay(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        self.machine.change(lambda state: state["volumes"]["junto-linux-old-cargo"].__setitem__("labels", {}))
        result = self.machine.sweep()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.removed(), ["junto-linux-old-target"])
        self.assertIn("Prefix junto-linux-old: its volume junto-linux-old-cargo is left; its images and its file stay",
                      result.stderr)
        self.assertEqual(len(self.machine.state()["images"]), 2)
        self.assertTrue((self.machine.last_runs / "junto-linux-old").exists())

    def test_an_unforeseen_fault_gives_a_warning_and_status_0(self):
        self.machine.prefix("junto-linux-old", 30, last_run_days=8)
        result = self.machine.sweep(extra={"FAKE_INSPECT_GARBAGE": "1"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the volumes of unused prefixes were not removed: ValueError", result.stderr)
        self.assertEqual(self.removed(), [])
        result = self.machine.sweep(extra={"PATH": "/nonexistent"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("warning: the volumes of unused prefixes were not removed: FileNotFoundError", result.stderr)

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

    def files(self, top):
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
            self.files(top)
            made = self.steps(top, lambda removal: volumes.empty(directory, removal))
            self.assertEqual(files(top), [])
            self.assertEqual([kind for kind, _ in made], ["rename"] * 5 + ["durable"] + ["remove"] * 5, made)
            self.assertEqual(made[5], ("durable", "."))
            self.assertEqual(sorted(path for kind, path in made if kind == "rename"),
                             ["ci-tools", "debug", "inner", "src", "x86_64-unknown-linux-gnu"])
            self.assertFalse([path for kind, path in made if kind == "remove" and not path.startswith(volumes.REMOVING)])

    def test_an_emptying_cut_at_any_step_leaves_each_entry_at_the_top_complete_or_gone(self):
        with tempfile.TemporaryDirectory() as directory:
            self.files(Path(directory))
            count = len(self.steps(Path(directory), lambda removal: volumes.empty(directory, removal),
                                   files_apart=True))
        for cut in range(count):
            with self.subTest(cut=cut), tempfile.TemporaryDirectory() as directory:
                top = Path(directory)
                self.files(top)
                with self.assertRaises(KeyboardInterrupt):
                    self.steps(top, lambda removal: volumes.empty(directory, removal), cut, files_apart=True)
                left = files(top)
                for entry in {path.split("/")[0] for path in self.PATHS}:
                    found = [path for path in left if path.startswith(entry + "/")]
                    self.assertIn(found, ([path for path in sorted(self.PATHS) if path.startswith(entry + "/")], []),
                                  left)

    def test_after_an_emptying_cut_at_any_step_the_next_check_removes_the_rest_and_states_no_smaller_size(self):
        with tempfile.TemporaryDirectory() as directory:
            self.files(Path(directory))
            volumes.measure(directory)
            count = len(self.steps(Path(directory), lambda removal: volumes.empty(directory, removal)))
        for cut in range(count):
            with self.subTest(cut=cut), tempfile.TemporaryDirectory() as directory:
                self.files(Path(directory))
                volumes.measure(directory)
                with self.assertRaises(KeyboardInterrupt):
                    self.steps(Path(directory), lambda removal: volumes.empty(directory, removal), cut)
                with contextlib.redirect_stderr(io.StringIO()):
                    size = volumes.keep_within(directory, "v", GIB, True)
                self.assertEqual(volumes.leftovers(directory), [])
                self.assertGreaterEqual(size, volumes.size_kib(directory))

    def test_trimming_renames_each_incremental_directory_and_makes_that_durable_before_it_removes_it(self):
        with tempfile.TemporaryDirectory() as directory:
            top = Path(directory)
            self.files(top)
            made = self.steps(top, lambda removal: volumes.trim(directory, removal))
            self.assertEqual([kind for kind, _ in made], ["rename"] * 2 + ["durable"] * 2 + ["remove"] * 2, made)
            self.assertEqual(sorted(path for kind, path in made if kind == "durable"),
                             ["debug", "x86_64-unknown-linux-gnu/debug"])
        with tempfile.TemporaryDirectory() as directory:
            top = Path(directory)
            self.files(top)
            with self.assertRaises(KeyboardInterrupt):
                self.steps(top, lambda removal: volumes.trim(directory, removal), 4)
            self.assertFalse([path for path in files(top) if "/incremental/" in f"/{path}"], files(top))
            self.assertEqual(len(volumes.leftovers(str(top))), 2)
            self.assertIn("debug/deps/liba-1.rlib", files(top))


if __name__ == "__main__":
    unittest.main()
