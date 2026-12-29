# Deployment files

The files that install a Junto server with Docker Compose. The steps are in [`docs/install.md`](../docs/install.md); the decisions are in ADR 0003, 0004, 0014, 0015, 0016, 0018, 0021, 0022 and 0617.

| Path | Content |
|---|---|
| `env.example` | Every setting, explained. Copy it to `.env`, which is not tracked. |
| `generate-secrets.sh` | Prints the secret settings with new random values. |
| `check-limits.sh` | Names each CPU limit of a form that is above the CPUs of the host, before the first start. |
| `base.yaml` | Each service, defined once. Not used alone. |
| `one-host.yaml` | Form 1: every component on one host with a public address. |
| `two-hosts-data.yaml`, `two-hosts-public.yaml` | Form 2: the data host and the public host. |
| `main-host.yaml`, `recordings-host.yaml` | Form 3: the main host, and the host of the recordings, which can be off. |
| `without-recorder.yaml` | Addition to `one-host.yaml`: a server without recordings and transcripts. The scripts take both files as `one-host.yaml:without-recorder.yaml`. |
| `local.yaml` | Every component on one machine without DNS names and TLS, for a trial and for the tests. |
| `livekit-common.yaml` | The settings of the media server that do not depend on the host. Every form repeats them in `LIVEKIT_CONFIG`, and `tests/check_rendered.py` compares them; the test servers of `tools/` add this file (ADR 0904). |
| `worker-gpu.yaml` | Addition to a form: the transcription worker on an NVIDIA GPU. |
| `backup.sh` | Backup of the database, the attachments and the recordings while the server runs. |
| `restore.sh` | Restore of such a backup. An interrupted run is followed by a second run. |
| `restore-images.yaml` | Restore override: requires explicit prebuilt server and init images and removes their build definitions. |
| `upgrade-undo.sh` | The way back to the copy of the database from before a migration. |
| `database-user.sh` | Once, for a deployment of an earlier release: gives the database to the role of the server. |
| `entry/Caddyfile` | The entry on port 443 with three server names. |
| `images/server/` | The server image: Dockerfile, hand-over of transcription jobs, volume owners. |
| `images/worker/` | The loop that runs transcription jobs in the worker container. |
| `images/recorder/` | The start script of the recorder, which saves partial files and passes the stop of the container on to the recorder. |
| `images/link/` | The image of the private link of forms 2 and 3. |
| `images/share/` | The files of the recordings between the two hosts of form 3: the server of the file system and the mount. |
| `images/postgres/` | The access rules of PostgreSQL, and the file that creates the role of the server. |
| `tests/` | Tests that need Docker and no public address. |

## Tests

```sh
tools/check-pins.sh                                   # pinned versions agree
deploy/tests/compose-config.sh                        # every form renders and follows the rules
python3 -B -m unittest discover -s deploy/tests -p 'test_*.py' # the restore image checks, the reading of the owner code, the comparison with livekit-common.yaml, and the end of the scripts that the recording driver runs
docker build -f deploy/images/server/Dockerfile -t junto-server .
python3 deploy/tests/check_licences.py junto-server   # the licence files of the image list every crate of the server
deploy/tests/transcribe-handover.sh junto-server      # the hand-over scripts, with two users
deploy/tests/recorder-start.sh junto-server           # the start script of the recorder
deploy/tests/entry.sh                                 # the entry selects by server name
deploy/tests/smoke.sh                                 # the local form starts, with the database role of the server
deploy/tests/backup-restore.sh                        # backup of a running server, refused restores, restores ended at three moments
deploy/tests/upgrade.sh                               # upgrade from a release without the database role of the server, a start stopped during its copy, and the way back
JUNTO_UPGRADE_FROM=v0.5.0 deploy/tests/upgrade.sh     # the same from a published release, whose server has that role
deploy/tests/one-host.sh                              # the one-host form on one machine
deploy/tests/two-hosts.sh                             # the two-host form on one machine, as two projects
deploy/tests/recordings-host.sh                       # form 3 on one machine: the main host goes on while the recordings host is absent
deploy/tests/link-entrypoint.sh                       # the start script of the link with stand-ins for wg and curl
deploy/tests/link-recovery.sh                         # the two link containers start again without a handshake and send their notices
(cd spikes/test-participant && cargo build --release)
deploy/tests/recording.sh                             # a recorded call with the real recorder, its failures, and backups during a recording
# form 3 with recorded calls while the link is cut
JUNTO_TEST_PARTICIPANT=spikes/test-participant/target/release/test-participant deploy/tests/recordings-host.sh
```

The last five build the images that do not exist yet, give their containers memory limits under 3 GB together, and remove everything at the end. `upgrade.sh` needs the commit of the earlier release in the checkout, and also builds the server image of that release. It prints which migrations wait between the two releases; when none waits, it states that and does not test the copy before a migration from that release. It uses the port `JUNTO_LOCAL_PORT` of the machine (default 8080). `one-host.sh` and `two-hosts.sh` need the ports 80, 443, 3478, 5349, 7880, 7881 and 7882 of the machine, because the media server and the entry use the network of the host; run one of them at a time. `recordings-host.sh` runs on Linux only and states that it did not run on another system; it needs the same ports except 80 and 443, the port `JUNTO_LOCAL_PORT` (default 18080), and the networks 172.31.243.0/24 to 172.31.246.0/24. `link-recovery.sh` takes about 20 minutes; it needs the networks 172.31.250.0/24 to 172.31.252.0/24 and the UDP port `JUNTO_TEST_LINK_PORT` (default 51821).
