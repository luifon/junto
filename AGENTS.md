# Guide to the repository

This file is for a person or a coding agent who opens the repository. It states where the parts of Junto are, how to build and test them, and the rules for a change. Each statement names the file that holds the details. When this file and the named file differ, the named file is correct, and this file must be corrected (ADR 0901).

## What Junto is

Junto is a self-hosted application for team text chat, voice and video calls, screen sharing, and call recording with transcripts. It has a server in Rust with PostgreSQL, a native desktop client built with gpui for macOS, Windows and Linux, LiveKit as the media server, a recorder, and a transcription worker.

- `docs/scope.md`: what the first version contains, what later versions can add, and what is not planned.
- `README.md`: the main design points.
- `CONTRIBUTING.md`: how a person contributes: pull request, contributor licence agreement, CI, review and merge (ADR 0907). The agreements are `docs/legal/cla-individual.md` and `docs/legal/cla-entity.md`; contributors sign them through the hosted CLA assistant, with the gist and the form of `docs/legal/cla-assistant-preface.md` and `docs/legal/cla-assistant-fields.json`.

## Crates

The Rust workspace is `Cargo.toml` at the root, with the members `crates/*`. The Rust version is in `rust-toolchain.toml`.

| Crate | Path | Content |
|---|---|---|
| `junto-protocol` | `crates/protocol` | The request, response and event types of the public API. The server and the client use them. |
| `junto-authz` | `crates/authz` | The permission model and the one function, `authorize`, that decides every permission of the server and of the client. |
| `junto-server` | `crates/server` | The server, with its migrations in `crates/server/migrations`. The binary `junto-server`, and `junto-openapi`, which writes the API documents in `docs/api/`. `crates/server/README.md` explains how to run it, its settings and its tests. |
| `junto-setup` | `crates/setup` | The setup tool: writes the structure of a server to a file and applies a file to a server, through the public API with an access token. |
| `junto-client-core` | `crates/client-core` | The client without a user interface: local storage, device keys, the API client, and the client flows. The binaries `junto-cli` (operates servers from a terminal), `junto-release` (creates releases), `junto-recover` (the recovery program of an installed package), `junto-installer` (the Windows setup program and the `uninstall.exe` of its folder, ADR 0728) and `junto-browser-host` (the native messaging host of the Junto browser extension, which shares a Chrome tab, ADR 0738). |
| `junto-media` | `crates/media` | The media engine of the client: sound devices, the media connection of a call, and the one call of a client over all its servers. See `crates/media/README.md`. |
| `junto-client` | `crates/client` | The desktop application: a gpui window on the client core. The binary `junto`, and `junto-screens`, which draws every screen to a PNG file without a window. `crates/client/README.md` has the layout of the crate. |
| `junto-icon` | `crates/icon` | Renders `packaging/icon/junto.svg` into the icon files of the packages. |

Outside the workspace:

- `workers/transcription/`: the transcription worker, in Python (ADR 0610 to 0614).
- `recording-layout/`: the browser page that the recorder draws for the composite recording (ADR 0602, ADR 0609).
- `spikes/`: the technical tests of step 0. They are not product code. `spikes/test-participant` is the call participant without a user interface that the server live tier and the deployment tests use.

## Decisions: `docs/adr/`

- `docs/adr/README.md` is the index. Numbers are grouped in ranges by area; a new record takes the next free number in the range of its area.
- ADR 0901 states how the repository is kept:
  - No personal information in a tracked file: no names, host names, addresses or account identifiers. The public repository address may appear, the contributor licence agreement names the company that receives the contributions, and release notes may credit contributors by their GitHub user name (ADR 0901). Examples and test data use invented values.
  - Comments are kept to a minimum.
  - An ADR states engineering decisions and their technical reasons only.
  - Every feature adds or changes an ADR, so that `docs/adr/` describes the current design.
  - The order for each feature: tests and a check in the running application, an independent review, fixes, the ADR, a local commit, and a pull request to `main`, which the maintainer merges as one merge commit after CI on its head commit and one independent review, or a push to `main` that the maintainer approves (ADR 0907).
- ADR 0902 is the testing strategy. ADR 0904 covers the server tests, ADR 0905 continuous integration, ADR 0906 the bound on the stack of one function, ADR 0912 the window tests on Windows, ADR 0913 the native media tests, ADR 0914 the measurement of the client per mode, ADR 0915 the processes, scheduled tasks, registry keys and dialogs that a test must not leave behind, ADR 0916 the window tests and the start check on macOS.
- ADR 0907 is the contribution and release policy: pull requests, the contributor licence agreement, the release cycle, version numbers, test builds and the conditions of 1.0.
- `docs/step-0/README.md` lists the technical tests of step 0 (ADR 0903).

## Documents for people who install Junto

- `docs/install.md`: install a server with Docker Compose (one host, two hosts, a trial on one machine), and back it up, restore it, upgrade it and remove it.
- `docs/client-macos.md`, `docs/client-linux.md`, `docs/client-windows.md`: install the desktop client from its package, how it updates, and how to restore the previous version.
- `docs/api/`: `openapi.json`, `events.json` and `structure-file.json`, generated from the code. After a change of a route, a type or an event, run `cargo run -p junto-server --bin junto-openapi` and commit the files. The test `openapi` of `junto-server` fails while a committed file differs from the code.

## Release

`docs/release.md` describes the release checks, client packages, server images, publication, freshness renewal and withdrawal. `packaging/README.md` gives the commands and key handling; ADR 0724, 0725, 0726, 0754 and 0755 describe the formats and packages, and ADR 0902 names the required systems. ADR 0907 states the release cycle, which version number changes, and the tags of test builds.

## `deploy/`

The files that install a server with Docker Compose. `deploy/README.md` lists each file; the decisions are in ADR 0003, 0004, 0014, 0015, 0016, 0018, 0021, 0022 and 0617.

- `livekit-common.yaml`: the settings of the media server that do not depend on the host. Every form repeats them, and every test server of `tools/` adds the file (ADR 0904).
- Compose files: `base.yaml` (each service, not used alone), `one-host.yaml`, `two-hosts-data.yaml` with `two-hosts-public.yaml`, `main-host.yaml` with `recordings-host.yaml` (recordings on a host that can be off), `without-recorder.yaml` (addition to `one-host.yaml`: no recordings), `local.yaml` (one machine without DNS names and TLS, for a trial and for the tests), `worker-gpu.yaml`, `restore-images.yaml`.
- `env.example`: every setting. A deployment copies it to `.env`, which is not tracked.
- Scripts: `generate-secrets.sh`, `check-limits.sh`, `backup.sh`, `restore.sh`, `upgrade-undo.sh`, `database-user.sh`.
- `images/`: the images of the server, the worker, the recorder, the link, the files of the recordings between two hosts and PostgreSQL. `entry/Caddyfile`: the entry on port 443.
- `tests/`: the deployment tests. They need Docker; the commands are in `deploy/README.md`.

## `packaging/`

The release tooling of the client: the macOS bundle, its disk image and their signing, the Linux tarball, AppImage and Debian package, the Windows ZIP and setup program, the update and recovery checks, and the public release and freshness keys (`update-keys.json`, `freshness-keys.json`). `packaging/icon/` holds the source of the application icon. The unit tests are the files `test_*.py`; the files `check_*.py` are checks that build and run packages. See `packaging/README.md`. The platform checks call `packaging/check_lifecycle.py`: install the real client of the workspace version, start to the first frame, let the installed client update itself to a second build of the same checkout with the next patch version, start again, recover the previous version and start it again, and compare the installation with the expected package at each stage. They use temporary test keys and empty profiles; the Linux check states whether it uses FUSE or extract-and-run (ADR 0725, 0754, 0755).

## `tools/`

- `tools/serial.sh <command>`: runs one heavy command at a time on the machine, with a shared lock file, at a lower priority. Run `cargo build`, `cargo test`, `cargo clippy` and Docker runs through it when other work shares the machine. `JUNTO_HEAVY_LOCK` names another lock file. On a 16-processor Linux host, the four worker locks `/tmp/junto-heavy.lock`, `/tmp/junto-heavy-2.lock`, `/tmp/junto-heavy-3.lock` and `/tmp/junto-heavy-4.lock` select processor pairs 0–1, 2–3, 4–5 and 6–7 for the container runner. CI reserves 8–15 (ADR 0905). An extra worker lock requires at least 10 GiB available memory, 30% processor idle over five seconds and 100 GiB free on the work filesystem. On Linux hosts with fewer than 16 processors, every caller also takes `/tmp/junto-heavy-machine.lock`, so workers and CI serialize while CI retains its separate checkout lock. Worker allocations then start at processor 0. An explicit `JUNTO_LINUX_CPU_FIRST` replaces the lock allocation; its caller must reserve a range that other work does not use.
- `tools/with-test-postgres.sh <command>`: starts a temporary PostgreSQL in Docker, gives the command `JUNTO_TEST_DATABASE_URL`, and removes the container with its volume. After a failure it prints the container state and its logs. `JUNTO_TEST_POSTGRES_CONTAINER` names the container (default `junto-dev-postgres`).
- `tools/with-test-livekit.sh <command>`: starts a temporary LiveKit server in development mode and removes it. It gives the command `JUNTO_TEST_LIVEKIT_API_URL`, `JUNTO_TEST_LIVEKIT_URL`, `JUNTO_TEST_LIVEKIT_API_KEY`, `JUNTO_TEST_LIVEKIT_API_SECRET`, `JUNTO_TEST_WEBHOOK_ADDRESS` and `JUNTO_TEST_LIVEKIT_CONTAINER`. Its settings: `JUNTO_TEST_LIVEKIT_CONTAINER` (default `junto-dev-livekit`), `JUNTO_TEST_LIVEKIT_PORT`, `JUNTO_TEST_LIVEKIT_TCP_PORT` and `JUNTO_TEST_LIVEKIT_UDP_PORT` (defaults 17880, 17881, 17882), `JUNTO_TEST_WEBHOOK_ADDRESS` (default `127.0.0.1:17890`; on Linux an address of the machine that the container reaches), `JUNTO_TEST_LIVEKIT_CPUS`, `JUNTO_TEST_LIVEKIT_MEMORY` and the optional `JUNTO_TEST_LIVEKIT_CPUSET`. The server has the settings of `deploy/livekit-common.yaml`, as every form of the deployment has (ADR 0904).
- Two checkouts that run tests on one machine at the same time each set their own value of these six variables: `JUNTO_TEST_POSTGRES_CONTAINER`, `JUNTO_TEST_LIVEKIT_CONTAINER`, `JUNTO_TEST_LIVEKIT_PORT`, `JUNTO_TEST_LIVEKIT_TCP_PORT`, `JUNTO_TEST_LIVEKIT_UDP_PORT` and `JUNTO_TEST_WEBHOOK_ADDRESS`.
- `tools/linux-container.sh <command>`: runs a command in the Linux build image (`tools/linux/Dockerfile`, ADR 0750), with its own PostgreSQL, LiveKit and PipeWire. It takes the lock of `tools/serial.sh` itself; do not wrap it in `tools/serial.sh`. `JUNTO_LINUX_CPU_FIRST` selects the first build processor, `JUNTO_LINUX_CPUS` the count, and `JUNTO_LINUX_SERVICE_CPU_FIRST` the first service processor (defaults to the build start, with the same count). `JUNTO_LINUX_CPU_SET` and `JUNTO_LINUX_SERVICE_CPU_SET` give both sets as lists instead. The runner validates both sets against the Docker host and bounds Cargo jobs by memory (ADR 0905); Python 3 is required on the host. It builds the image only when the files of `tools/linux` changed (the label `junto-linux-inputs`). `JUNTO_LINUX_INSTANCE` names the containers of one of several commands of one prefix at the same time, and `JUNTO_LINUX_SERVICES=none` starts no PostgreSQL and LiveKit. Outside CI the build container keeps the volumes within limits before its command, and ends with status 75 when the build does not start; the runner removes the labelled volumes and image of another prefix without a run for some days (`tools/linux/within-limits.sh`, `tools/linux/volumes.py`, ADR 0905): `JUNTO_LINUX_TARGET_LIMIT_GIB` (60), `JUNTO_LINUX_CARGO_LIMIT_GIB` (8), `JUNTO_LINUX_FREE_GIB` (20, the free space below which the build does not start), `JUNTO_LINUX_UNUSED_DAYS` (7); `JUNTO_LINUX_VOLUME_CHECK=none`, which CI sets, turns this off.
- `tools/dev-server.sh`: a development server with a temporary database; it prints the address and the one-time owner code. `--media` also starts LiveKit.
- `tools/check-pins.sh`: fails when a version that two files state differs between them, or when an image, a CI action, a Debian package of an image or a package that a workflow installs is not pinned (ADR 0014, ADR 0905).
- `tools/process_usage.py <path>`: reads the memory, the processor time and the threads of every process whose executable is under a path, by the method of the `modes` target, to compare another application with the client (ADR 0914).
- `tools/check-condition-wait.sh` (ADR 0786), `tools/check-client-start.sh` (a native start of the client with an empty data directory), `tools/native-devices.sh` (ADR 0913).
- `tools/check_single_instance.py <binary>`: on an isolated X11 display, checks a second start restoring the same process's minimized and closed main window, and two profiles running independently. The Linux CI job runs it through `tools/linux/display.sh x11`.
- `tools/check_window_placement.py <binary>`: on the isolated X11 display, moves and resizes the real main window, restarts it windowed and maximized, restores normal bounds and checks fullscreen and a removed monitor with a smaller work area. The Linux CI job also drives the opt-in `native_placement` target for the detached window (ADR 0730).
- `tools/with_native_postgres.py <command>`: on macOS, starts the PostgreSQL build for macOS without Docker, of the version and SHA-256 in `tools/ci/pins.sh`, gives the command `JUNTO_TEST_DATABASE_URL`, and removes the database. The macOS CI job runs the window tests with it (ADR 0916). `JUNTO_TEST_POSTGRES_DOWNLOADS` names the folder of the download (default `~/.cache/junto-postgres`).
- `tools/with_native_livekit.py <command>`: on Windows (and on Linux), starts the LiveKit release of the version of the test image without Docker, checked by its SHA-256 and kept in `JUNTO_TEST_LIVEKIT_DOWNLOADS` (default `~/.cache/junto-livekit`), with the settings of `tools/with-test-livekit.sh`, its signalling on 127.0.0.1 and its UDP port on 127.0.0.1, on Windows also on the private IPv4 networks of the machine, which the inbound firewall rule `junto-test-livekit` for the program blocks from other machines; the elevated setup (`ci.sh setup-windows`, and an elevated step of the GitHub workflow) creates the rule, `--fetch` and each start on Windows only check that it is in effect (the firewall on in the profiles of the connected networks, the rule blocking UDP to the program from every address), and LiveKit does not start there otherwise (the webhook address must be `127.0.0.1:<port>`); it gives the command the variables of that script except `JUNTO_TEST_LIVEKIT_CONTAINER`. The Windows CI job runs the window tests of calls with it (ADR 0905).
- `tools/with_native_ffmpeg.py <command>`: on Windows, puts the folder of `ffmpeg` and `ffprobe` of the FFmpeg build for Windows of the version of the server image first on the path of the command, checked by its SHA-256 and kept in `JUNTO_TEST_FFMPEG_DOWNLOADS` (default `~/.cache/junto-ffmpeg`). It gives no `JUNTO_FFMPEG` or `JUNTO_FFPROBE`: a server without `JUNTO_RECORDINGS_DIR` refuses them. The Windows CI job runs the window tests of recordings with it (ADR 0905).
- `tools/linux/`: the Linux build image and its runner. `tools/windows/`: the setup and the lock of the Windows CI machine, and PostgreSQL for the window tests on Windows (ADR 0912).

## Continuous integration: `tools/ci/` (ADR 0905)

- Each job is one script: `rust-linux.sh`, the optional `rust-linux-devices.sh`, `rust-other-systems.sh` (macOS and Windows), the optional `rust-windows-measure.sh` and `rust-windows-release.sh` (Windows), `licences.sh`, `layout-page.sh`, `transcription-worker.sh`, `deployment.sh`. The images and tool versions of the jobs are in `tools/ci/pins.sh`.
- `.github/workflows/ci.yml` calls the same scripts. Each action is named by its commit hash.
- CI runs on three machines of the project and is started with `tools/ci/ci.sh`:
  - `ci.sh run <commit>` sends the commit to the Linux host and to the Windows machine over SSH and starts their jobs: on Linux `rust-linux`, `licences`, `transcription-worker`, `layout-page`; on Windows `rust-windows`.
  - `ci.sh local <commit>` runs the macOS jobs on the local machine: `rust-macos` and `deployment`.
  - `ci.sh status <commit>` prints `passed` when each job of the three machines passed in the latest run of the commit that has the job, so a run of only the failed jobs completes an earlier run. With `JUNTO_CI_GITHUB_STATUS=<owner>/<name>` in `.env.local`, it also sets the commit status `junto-ci` on GitHub once every job has a result.
  - Without named jobs, `ci.sh run` and `ci.sh local` run only the jobs that the change since the merge base with `main` needs (`tools/ci/changes.py`; `ci.sh select <commit>` prints them, `--all` runs every job).
  - `ci.sh run <commit> rust-linux-devices` explicitly selects media crate checks, the media and window live tiers and a native camera check. It is absent from the default jobs. Only its camera step passes video device nodes into the container; it requires an available camera and saves no captured pictures (ADR 0905, ADR 0913).
  - `ci.sh run <commit> rust-windows-measure` runs the measurements that need the desktop of the Windows machine and prints them as tables in its log: the processor time of a window share and of an application share (ADR 0738, ADR 0914). It is absent from the default jobs and checks nothing.
  - `ci.sh run <commit> rust-windows-release` runs the panic report tests of the client in a release build with line tables, before a release (`docs/release.md`). It is absent from the default jobs.
  - The addresses of the machines come from `.env.local`, which is not tracked.
- In the Linux job, `budget.py` adds the processors of the free worker locks and the available memory to each step that compiles, and `lanes.py` runs the test programs and the screens in lanes at the same time when that budget allows. Each step logs its start, end and duration.
- `run-jobs.sh` runs the jobs of a run on one machine, each in a group of processes of its own (`group.py`), with the run lock of `tools/serial.sh --inherited`.
- `caches.py` keeps the caches of each machine under their size caps before and after each run, empties a target cache that another runner version wrote, and before a run decides from the free space and the recorded use of earlier runs whether the run keeps them, empties them or starts no job; a machine sets other limits in the file `settings` of its CI directory.
- The Linux job runs format, clippy of the workspace and of each crate alone (`tools/ci/each_crate.py`), the workspace build and suite, the ignored `junto-media` tests `linux_audio` and `tls_trust`, the ignored window tests of calls (`live::`) in a lane of their own, the Python unit tests, the check of the Linux packages, and the comparison of `docs/api/` with the generated files, in the Linux build image. The macOS and Windows jobs run clippy of the workspace, build every target, run the tests that need no database, and run the window tests with PostgreSQL; macOS also runs clippy of each crate alone, the library and API tests of the server, the media unit tests, the signing and update checks, the start of the bundle of the client build until its first frame, and the native panic test (ADR 0757), which the Linux and Windows jobs also run; the Linux job also runs the focus test of a press on a notification under Wayland (ADR 0752); Windows also runs the window tests of calls against the LiveKit release for Windows (`tools/with_native_livekit.py`), the check of the Windows package, and fails when a dialog of the system that its tests opened stays open (ADR 0915). On Windows the window tests of calls run only for a change that needs them (`tools/ci/changes.py`, otherwise `rust-windows:base`) and in a run of every job, of named jobs and in the nightly run; after the steps that use the desktop, the tests run in lanes at the same time as the memory of the machine allows (`tools/ci/lanes.py` with `JUNTO_CI_LANES=machine`).

## `vendor/`

Copies of the build inputs of `cpal` 0.18.2, `livekit` 0.9.4, `webrtc-sys` 0.3.48 and `webrtc-sys-build` 0.3.19, and of `gpui-pre` 0.3.8, `gpui-pre-scheduler` 0.3.8, `gpui-pre-linux` 0.3.8 and `gpui-pre-macos` 0.3.8, and of the component library `gpui-base` 0.7.1, and of the library of strong noise suppression `deep_filter` 0.5.7-pre (a path dependency of `junto-media`, with its model file, which every client package carries), with corrections. The `[patch.crates-io]` section of `Cargo.toml` uses them, and `spikes/test-participant` uses the three copies of the call library. Each change carries a `Modified:` comment.

- `vendor/README.md`: the checksum of each source archive, the files that were kept, each correction, when to remove it, and the tests to run when a copy is replaced.
- ADR 0733 explains each correction of the call library and its regression checks, ADR 0757 those of gpui and of `gpui-base`. A change of a copy also changes `vendor/README.md` and the ADR of the copy.

## Build

```sh
cargo build --workspace
```

- On Windows every crate uses the static C runtime (`.cargo/config.toml`, ADR 0753).
- On Linux the system packages are those of `tools/linux/Dockerfile`; `tools/linux-container.sh cargo build --workspace` builds in that image.
- The workspace lints are in `Cargo.toml`: unsafe code is forbidden (`junto-server` allows it only in `storage::windows_space` and `starter::windows_process`; `junto-media` and `junto-client-core` allow it in named modules), `unwrap` and `expect` are denied, and the stack of one function has the bound of `clippy.toml` (ADR 0906).
- A local server and client: `crates/client/README.md`, section "Run it locally".

## Test tiers

Run each heavy command through `tools/serial.sh` when other work shares the machine. The tests of `junto-client`, `junto-client-core` and `junto-media` that need a server start the `junto-server` binary of the target directory (or `JUNTO_SERVER_BIN`), so run `cargo build --workspace` first.

- **Workspace suite.** Needs Docker, and `ffmpeg` and `ffprobe` with `libopus` and `libx264`. It does not run ignored tests.

  ```sh
  cargo build --workspace
  tools/with-test-postgres.sh tools/serial.sh cargo test --workspace
  ```

  The tests that need no database: `cargo test -p junto-authz -p junto-protocol`.

- **Window live tier.** The window against a real server and LiveKit:

  ```sh
  tools/with-test-postgres.sh tools/with-test-livekit.sh tools/serial.sh \
      cargo test -p junto-client --test app live:: -- --ignored
  ```

- **Media live tier.** The media engine against a real server and LiveKit; `--test calls` limits it to the call tests:

  ```sh
  tools/with-test-postgres.sh tools/with-test-livekit.sh tools/serial.sh \
      cargo test -p junto-media -- --ignored
  ```

  On Linux: `tools/linux-container.sh cargo test -p junto-media --no-fail-fast -- --ignored`. It includes the TURN TLS trust test and the tests with virtual sound devices, which need `JUNTO_TEST_VIRTUAL_AUDIO=1`; the container sets it. Do not set it on a desktop session. The test `share::a_watched_share_arrives_at_the_full_rate_that_its_sharer_chose` needs 4 processors (the default `JUNTO_LINUX_CPUS` of the container) and fails at its start on fewer (ADR 0773).

- **Server live tier.** The server against LiveKit with the participants of `spikes/test-participant`, and a tier with the real transcription worker (`transcriber_real::`). The commands are in `crates/server/README.md`, section "Tests".

- **Native targets on macOS** (ADR 0902). They run without the test runner, on the main thread, and do nothing without their variable:
  - `frames` (ADR 0774): `JUNTO_TEST_FRAMES=1 tools/with-test-postgres.sh tools/with-test-livekit.sh tools/serial.sh cargo test -p junto-client --test frames`
  - `endurance`: `JUNTO_TEST_ENDURANCE=1` with the same wrappers and `--test endurance`. `JUNTO_TEST_ENDURANCE_MINUTES` sets the measured time (default 10).
  - `modes` (ADR 0914): `JUNTO_TEST_MODES=1` with the same wrappers, `--release` and `--test modes`, after `cargo build --release -p junto-server` and the release build of `spikes/test-participant`. It measures one window per process in seven modes and prints the table; `JUNTO_TEST_MODES_PROFILE` names a directory for the profiles of each mode. `JUNTO_TEST_MODES_CODEC=h264` makes the participants send H.264 instead of VP8. `docs/client-performance.md` has the measured figures.
  - `native_macos_windows` (ADR 0757): `JUNTO_TEST_NATIVE_MACOS_WINDOWS=1 cargo test -p junto-client --test native_macos_windows`. Two native processes check main/call maximize, restart and restore, then Dock reopening with call still visible; no server. The macOS CI job runs it.
  - `native_panics` (ADR 0757): `JUNTO_TEST_NATIVE_PANICS=1 cargo test -p junto-client --test native_panics`. It needs no server; a panic in a task and in a press posted through AppKit, after which the client must continue. It also runs on Windows and Linux with a desktop, where only the task panics; the CI jobs of the three systems run it.
  - `rehearsal`: against a deployment installed with `docs/install.md` ("Trial on one machine"), with `JUNTO_REHEARSAL_ADDRESS`, `JUNTO_REHEARSAL_OWNER_CODE_FILE`, `JUNTO_REHEARSAL_SPEECH` and `JUNTO_REHEARSAL_WORK`. See `crates/client/tests/rehearsal/main.rs`.
  - Native device stages (ADR 0913): `JUNTO_TEST_NATIVE_DEVICES=1 tools/native-devices.sh <stage>`. They open real devices and need a person at the machine and the BlackHole virtual sound device; a permission request also needs `JUNTO_TEST_PERMISSION_REQUEST`. The stages that start services need the six variables above. See `crates/media/tests/native/README.md`.

- **Other tests.** The Python unit tests of `packaging/`, `tools/ci/`, `tools/linux/` and `tools/windows/` (`python3 -m unittest discover -s <directory> -p "test_*.py"`), `python3 tools/test_test_services.py`, `python3 tools/test_with_native_postgres.py`, `python3 tools/test_native_programs.py` and `python3 tools/test_process_usage.py`; the deployment tests in `deploy/README.md`; the transcription worker and the layout page through their CI scripts in `tools/ci/`.

## Before a commit

These must pass:

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo update --dry-run --quiet && cargo deny check` (`deny.toml`, ADR 0801); the first command renews the cached index entries from which `cargo deny` reads whether a version is yanked, as `tools/ci/licences.sh` does (ADR 0905)
- `tools/check-pins.sh`
- the workspace suite
- the window live tier and the media live tier, when call, media or window code changed; the tests that `vendor/README.md` names, when a copy in `vendor/` changed
- the packaging unit tests, after `cargo build --workspace`, when `packaging/` or the release code of `junto-client-core` changed
- the regenerated `docs/api/`, when a route, a type or an event changed

Also:

- An ADR is added or changed for each decision (ADR 0901).
- The staged change contains no personal information, host names, addresses, account identifiers, keys or other secrets (ADR 0901).
