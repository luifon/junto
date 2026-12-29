# 0617. Recordings on a second host that can be off

## Status

Accepted

Tested on 2026-12-27 on one Linux machine with the two hosts as two Compose projects (`deploy/tests/recordings-host.sh`). Not tested: two machines, and the processing of a recording over the line of a real deployment.

## Context

The two-host form of ADR 0003 puts the server and its data on the host without a public address. The whole server is then unavailable while that host, or its line, is off. The one-host form needs a public host with the processors, the memory and the disk that the recorder, the transcription worker and the files of the recordings need. An operator with a small public host and a larger host at another place could have either an always available server without recordings, or recordings and a server that is as available as the other place.

The parts that need the larger host are the recorder, the worker and the files. Nothing else of the server needs them. But the server reads and writes the files itself: it joins and checks them, serves them, deletes them, states their free space, and hands jobs to the worker through a directory (ADR 0016).

A directory of a network file system has two properties that a local one does not have:

- When it is not mounted, an empty directory of the host is in its place. A server that reads it would conclude that every file is lost.
- When the other host does not answer, a call of the file system waits. The wait can have no end.

## Decision

### The form

- A third form has two Compose files. `main-host.yaml` runs on the public host: the server, PostgreSQL, the attachments, the media server, Redis, the entry and one end of the private link. `recordings-host.yaml` runs on the other host: the recorder, the transcription worker, the files of the recordings, a server of a network file system for them, and the other end of the link.
- The recordings host opens the link and publishes no port, as the data host of the two-host form. The link forwards Redis and the HTTP port of the server toward it, and the file system from it.
- While the recordings host is off, everything except the recordings works. The main host does not wait for it at any time, also not at its own start.

### The file system

- The files are one volume of the recordings host with the directories `recordings` and `spool`. The recorder has only `recordings`.
- The recordings host serves the volume by NFS 3 with NFS-Ganesha, a server in userspace, in a container without the capabilities of an administrator of the host. One client address may use it: the link. The rights of a file are those of its owner and groups, as on one host, because the server of the file system acts as the user and with the groups of each request. The user root of the client has no rights.
- Version 3, because it has no state between the two hosts, so either starts again without the other, and because it repeats a request that has no answer. A client of version 4 waits without an end while its TCP connection stands, and the forwarder of the link keeps that connection for a link that is cut. Clients of Linux 7 also send requests of version 4.1 that NFS-Ganesha 6.5 refuses, which fails the call of the program, and have no version 4.0.
- On the main host, the container `share` keeps the file system mounted at `JUNTO_RECORDINGS_MOUNT`. It tries until the other host answers, and mounts again when the file system is another one. The server has the directory above the mount with the propagation `rslave`, so the mount appears in a server that started before it. A volume of Docker of the type NFS would stop the start of the server while the other host is off.
- A mount needs the capability `SYS_ADMIN`, and the profile of Docker for AppArmor forbids it. So this container has that capability and no profile. It uses the network of the host, because the connections of a mount end with the network namespace that made them. It has one directory of the host, listens on no port and runs one script.
- The mount has the options `soft`, `timeo=50` and `retrans=1`: a call ends with an error after 10 to 20 seconds. The directory below the mount belongs to root, so the server cannot write into it.
- Neither end keeps the names of a directory, and NFS-Ganesha keeps no attributes. The recorder and the worker write into the volume beside NFS-Ganesha, which learns nothing of it. With its defaults, a finished file was absent for the server for more than 60 seconds, and the server ended a complete recording with `files_missing`.
- The link ends a forwarded connection of the file system when the other end is silent for 10 seconds, so that a new connection is made as soon as the link is back.

### The server

- `JUNTO_RECORDINGS_REMOTE=true` states that the directory of the recordings is a file system of another host.
- The recordings host keeps the marker file `.junto-recordings` in the directory. Every 5 seconds the server looks for the marker and reads the free space, with a time limit of 5 seconds. The free space always comes from the other host; the attributes of the marker can be a copy of the client. At most four looks hold a thread at one time. The files are reached when the last look found both.
- Every use of the files asks for the outcome of the last look. No request, health check or pass of the server makes the first call to an absent file system.
- What the server finds about a file counts only when a look after it succeeds and the files did not go away since the work began. The server counts each loss for this: a cut of half a minute can lie inside a processing of minutes, and a program that read during it reports a damaged or short file. So a file that is not there, a directory that could not be deleted, a join that failed and a transcript that was not written are not facts while the host is absent: no row changes, no attempt is counted, and the work is done after the return.
- Nothing is written before a look that succeeds.
- An audio track without a file is looked for in each of the three attempts, with 30 seconds between them. After a power loss of the recordings host, the server can reach the files before the start script of the recorder has saved the audio of the lost jobs (ADR 0606).
- `junto-server unnamed-files --remove`, which each backup runs, never removes a recording on another host. A restore of the database does not replace those files, so a recording that is newer than the backup has its only copy there. The command lists them, and the operator deletes them on the recordings host.
- `JUNTO_RECORDINGS_REMOTE=true` without a directory and a recorder states that earlier recordings of the database are not on this host. `without-recorder.yaml` sets it, so that a backup of such a server is made and names them in `left-out`. Without the setting, a backup command that does not see the directory of the recordings is still refused (ADR 0018).
- The health route states `recordings_reachable`. It is absent for files on the same host. A server whose recordings host is absent is healthy.

While the host is absent:

| Action | Result |
|---|---|
| Messages, calls, files of messages, exports of messages | As always. An export with recordings waits, and the exports after it do not. |
| The list of the recordings, their transcripts, the search in them | As always: they are in the database. |
| A download of a file | `503 recordings_unavailable` |
| A start of a recording | `503 recordings_unavailable` |
| A removal of a recording | Accepted. The files are deleted after the return. |
| A recording that runs | Goes on for 60 seconds, because the recorder writes on its own host. Then the server ends it with the reason `host_unreachable`. The call goes on, and the files are processed after the return. |
| Processing and transcription | Wait. No attempt is counted. |
| A backup | Has every part except the files of the recordings, which it names in `left-out`. |

### What the clients show

- The snapshot has `recording_service`: `available`, `unavailable` or `no_recorder`. The event `recording_service_changed` states each change, and the state at each start of the server. A client takes a server without the field to be available.
- While the recordings are unavailable, "Record" is disabled and states why, and the card of a recording states that its files cannot be opened now. Its transcript stays readable. A server without a recorder offers no "Record".

### A time limit for recordings states what it deletes

A time limit deletes older recordings at the next pass of the server, and nobody can restore them. `GET /api/v1/workspaces/{workspace_id}/recording-retention/effect/{days}` states how many a limit would delete now. The window asks for it before it saves a limit. When the number is not zero, it states the number and asks for a confirmation. With a server that does not have the route, it always asks, without a number.

### Where a recording is processed

The server on the main host joins and checks the files, over the link. For one hour of 1080p (1.1 GB) over a link with 100 Mbit/s and 28 ms, with the server and the link on one processor, this took 9 minutes, 24 seconds of processor time of `ffmpeg` and `ffprobe`, and 6.7 GB on the line. Another process on the same processor, which stood for the media server, woke as punctually as without that work (99 % within 1.5 ms). So the processor of a small public host carries it. The line carries about six times the size of the recording, during and after the calls.

One run of a program for files of another host may take 6 hours instead of 1.

## Alternatives

- The two-host form of ADR 0003: the whole server is off with the host of the data.
- The files on the public host and only the recorder and the worker on the other one: the public host needs the disk for all recordings, and the recorder still needs a path to it.
- A copy of finished files to an object store: another service to run, and a second path for reading, deleting and exporting files.
- The kernel's NFS server on the recordings host: it needs a container with the rights of an administrator on that host, and modules of its kernel.
- Processing on the recordings host: it saves the traffic, and needs a service there that runs programs for the server. It can be added when the traffic is a problem.

## Consequences

- An operator can turn the recordings host off at any time. The recorder must not record then: its files are complete only when the recorder ends them.
- A cut of the link also takes Redis away from the recorder. A cut of some seconds can leave a recording partly failed, as in the two-host form.
- Each host is backed up on its own (`docs/install.md`). A restore of the database to an earlier time leaves directories of later recordings, which `junto-server unnamed-files` names and does not remove.
- Every process on the main host that uses the network of the host can reach the file system through the link. Its server trusts the user number that a request states. The main host must run no program of others with that network.
- `crates/server/tests/api/recording_host.rs` checks the server with a directory that is taken away and put back: also a file system that does not answer. `deploy/tests/recordings-host.sh` checks the two forms, with a link that is cut without an end of its connections, a restart of the server during the absence, and containers that were created again; with the test participant it records calls during the cuts. It runs on Linux only, as the main host does: Docker on macOS and Windows shares no mount between the host and a container, so there the job `deployment` states that this test did not run.
