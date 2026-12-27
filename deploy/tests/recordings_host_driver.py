"""Records calls while the recordings host goes away and returns (ADR 0617), for
deploy/tests/recordings-host.sh, with the parts of recording_driver.py.

The link of the recordings host loses its network without an end of any connection, as a
host does whose power or line fails.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import time
from typing import Any

import recording_driver as parts
from junto_api import Unexpected
from recording_driver import SOURCES, Deployment, Failed, Scene, report, start_call, wait_for

FILES = "/var/lib/junto/recordings-host/files"


class Link:
    """The link container of the recordings host and its network."""

    def __init__(self, arguments: argparse.Namespace) -> None:
        self.container, self.network, self.address = arguments.link, arguments.network, arguments.address

    def cut(self) -> None:
        subprocess.run(["docker", "network", "disconnect", self.network, self.container], check=True)

    def mend(self) -> None:
        subprocess.run(
            ["docker", "network", "connect", "--alias", "link", "--ip", self.address, self.network, self.container], check=True
        )


def service(scene: Scene) -> str:
    return str(scene.owner.get("/api/v1/snapshot")["recording_service"])


def wait_service(scene: Scene, state: str, seconds: float) -> float:
    since = time.monotonic()
    wait_for(f"the recordings are {state}", lambda: service(scene) == state, seconds, 0.5)
    return time.monotonic() - since


def composite(detail: dict[str, Any]) -> dict[str, Any]:
    found: dict[str, Any] = next(part for part in detail["segments"] if part["source"] == "composite")
    return found


def video_status(scene: Scene, detail: dict[str, Any]) -> int:
    path = f"/api/v1/recordings/{detail['recording']['id']}/segments/{composite(detail)['id']}/file"
    return int(scene.owner.call("GET", path).status)


def record(scene: Scene, seconds: float) -> str:
    recording_id = scene.start_recording()
    scene.wait_recording(recording_id, SOURCES)
    time.sleep(seconds)
    return recording_id


def stop(scene: Scene) -> None:
    """Stops the recording, and asks again after "busy", as a client does (ADR 0009)."""
    for _ in range(5):
        answer = scene.owner.call("DELETE", f"/api/v1/channels/{scene.channel_id}/call/recording")
        if answer.error_code() != "busy":
            break
        time.sleep(1)
    if answer.status != 204:
        raise Failed(f"the stop of the recording got {answer.status}")


def attempts(scene: Scene, recording_id: str) -> str:
    return scene.deployment.sql(f"select processing_attempts from recordings where id = '{recording_id}'")


def whole(scene: Scene, recording_id: str, what: str, states: tuple[str, ...] = ("ready",)) -> dict[str, Any]:
    detail = scene.wait_final(recording_id, 300)
    state = detail["recording"]["state"]
    report.check(f"{what}: the recording is {' or '.join(states)}, and its video is downloaded",
                 state in states and video_status(scene, detail) == 200, (state, detail["segments"]))
    return detail


def absent(scene: Scene, link: Link, done: dict[str, Any]) -> None:
    link.cut()
    try:
        seconds = wait_service(scene, "unavailable", 45)
        report.ok(f"the absent host is stated after {seconds:.0f} s")
        started = time.monotonic()
        recording = done["recording"]
        listed = scene.owner.get(f"/api/v1/recordings/{recording['id']}")
        refused = scene.owner.call("PUT", f"/api/v1/channels/{scene.channel_id}/call/recording", {})
        file_status = video_status(scene, done)
        took = time.monotonic() - started
        report.check("the recording stays listed, its file answers 503, and a start is refused with its reason",
                     listed["recording"]["state"] == recording["state"] and file_status == 503
                     and refused.status == 503 and refused.error_code() == "recordings_unavailable",
                     (listed["recording"]["state"], file_status, refused.status))
        report.check("these answers do not wait for the absent host", took < 3, took)
        removed = scene.owner.call("DELETE", f"/api/v1/recordings/{recording['id']}").status
        report.check("a removal is accepted", removed == 204, removed)
    finally:
        link.mend()
    seconds = wait_service(scene, "available", 90)
    report.ok(f"the files are reached {seconds:.0f} s after the link is back")
    gone = lambda: scene.deployment.inside(
        "server", f"test ! -e {parts.RECORDINGS}/{recording['id']} && echo gone || true").strip() == "gone"
    wait_for("the files of the removed recording are deleted", gone, 60)
    report.ok("the files of the removed recording are deleted then")


def main() -> int:
    parser = argparse.ArgumentParser()
    for name in ("project", "env-file", "origin", "participant", "link", "network", "address"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--compose-file", action="append", required=True)
    parser.set_defaults(speech=None)
    arguments = parser.parse_args()
    parts.RECORDINGS = f"{FILES}/recordings"
    link = Link(arguments)
    scene: Scene | None = None
    try:
        scene = Scene(arguments, Deployment(arguments), members=3)
        wait_service(scene, "available", 60)
        start_call(scene, arguments)
        first = record(scene, 8)
        stop(scene)
        done = whole(scene, first, "a call recorded on the other host")
        transcript = lambda: scene.recording(first)["recording"]["transcript"] in ("failed", "ready")
        wait_for("the worker on the other host took the transcription job", transcript, 300)
        report.ok("the worker on the other host took the transcription job")
        absent(scene, link, done)

        # The recorder writes on its own host, so a short cut costs no recording. It reaches
        # Redis through the link, so a part of the recording can end.
        short = record(scene, 5)
        link.cut()
        time.sleep(20)
        link.mend()
        wait_service(scene, "available", 90)
        time.sleep(5)
        state = scene.recording(short)["recording"]
        report.check("a cut of 20 seconds does not stop the recording", state["stop"] is None, state)
        stop(scene)
        whole(scene, short, "a cut of 20 seconds during the recording", ("ready", "partly_failed"))

        long = record(scene, 5)
        link.cut()
        try:
            ended = lambda: scene.recording(long)["recording"]["stop"]
            end = wait_for("the server ends the recording", ended, 150)
            report.check("a longer cut ends the recording with its reason", end["reason"] == "host_unreachable", end)
            report.check("the call goes on", len(scene.people_in_call()) == 3, scene.people_in_call())
        finally:
            link.mend()
        wait_service(scene, "available", 90)
        whole(scene, long, "a longer cut during the recording", ("ready", "partly_failed"))

        cut = record(scene, 5)
        stop(scene)
        link.cut()
        try:
            wait_service(scene, "unavailable", 45)
            time.sleep(30)
            state = scene.recording(cut)["recording"]["state"]
            tried = int(attempts(scene, cut))
            report.check("the processing waits for the absent host, and no attempt is lost to it",
                         state not in ("failed", "partly_failed") and tried <= 1, (state, tried))
        finally:
            link.mend()
        whole(scene, cut, "a cut during the processing", ("ready", "partly_failed"))
        scene.everybody_leaves()
    except (Failed, Unexpected, subprocess.SubprocessError, OSError, ValueError, KeyError, StopIteration) as error:
        report.fail("the test stopped at a step that the later steps need", f"{type(error).__name__}: {error}")
    finally:
        if scene is not None:
            for participant in scene.participants:
                participant.kill()
    print(f"{report.failures} check(s) failed" if report.failures else "all checks of the calls passed")
    return 1 if report.failures else 0


if __name__ == "__main__":
    sys.exit(main())
