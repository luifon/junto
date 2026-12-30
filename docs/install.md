# Installing a Junto server

This document describes how a person with a Linux host and Docker installs a complete Junto server from this repository, and how to back it up, upgrade it and remove it. The decisions behind it are in ADR 0003 (the forms), ADR 0004 (names and network paths), ADR 0005 (backups and upgrades), ADR 0014 (images), ADR 0015 (the Compose files), ADR 0016 (the hand-over to the transcription worker), ADR 0018 (what the server does for a backup and before a migration), ADR 0020 (the recorder container), ADR 0021 (backup, restore and upgrade in the deployment), ADR 0022 (the database role of the server) and ADR 0617 (recordings on a second host).

The project publishes no built image. Every image is built on the host from this repository, or pulled from its publisher by a digest that the repository states.

## What runs

| Container | What it is | Image |
|---|---|---|
| `server` | The Junto server, with `ffmpeg`, `ffprobe` and the recording layout page | built from `deploy/images/server/` |
| `postgres` | PostgreSQL 17, with the access rules and the role of the server from `deploy/images/postgres/` | pulled |
| `livekit` | The media server, LiveKit 1.14.1 | pulled |
| `redis` | Redis 7.2, which the media server and the recorder need | pulled |
| `recorder` | The recorder, LiveKit Egress 1.15.0 | pulled |
| `worker` | The transcription worker, and the loop that takes its jobs | built from `workers/transcription/` |
| `entry` | The entry on port 443: TLS for three server names | pulled |
| `link` | One end of the private link, in the forms with two hosts only | built from `deploy/images/link/` |
| `share` | The files of the recordings between two hosts, in the form with a recordings host only: it serves them on that host and mounts them on the main host | built from `deploy/images/share/` |
| `init` | Sets owner and mode of the volume directories at each start, then exits | the server image |

There are three forms (ADR 0003), each with its own Compose files in `deploy/`:

1. **One host** with a public address: `one-host.yaml`. All containers run on that host.
2. **Two hosts**: `two-hosts-data.yaml` on the data host (server, PostgreSQL, files, recorder, worker) and `two-hosts-public.yaml` on the public host (media server, Redis, entry). The data host needs no inbound connection; its link container opens a WireGuard link to the public host. The whole server is unavailable while the data host is off.
3. **A main host with a recordings host**: `main-host.yaml` on a host with a public address (server, PostgreSQL, attachments, media server, Redis, entry) and `recordings-host.yaml` on another host, which needs no inbound connection (recorder, worker, files of the recordings). While the recordings host is off, everything except the recordings works (ADR 0617).

A host that has no room for the recorder and the worker can also run the first form without recordings: name `without-recorder.yaml` after `one-host.yaml` in every `docker compose` command (`-f one-host.yaml -f without-recorder.yaml`), give both to the scripts of `deploy/` as `one-host.yaml:without-recorder.yaml`, and set `JUNTO_MODELS_DIR=/var/empty`.

The file `local.yaml` runs everything on one machine without DNS names and TLS, for a trial (see "Trial on one machine").

The `docker compose` commands of this document run in the directory `deploy/`, where Compose finds `.env`. The commands that start with `deploy/` run in the root of the repository.

## Requirements

- A Linux host on x86-64 or arm64 with Docker Engine and the Compose plugin. The files were run with Docker Engine 29.2 and Compose 5.0. The trial of "Trial on one machine" also runs on a Mac with Docker Desktop, and needs none of the names, addresses and ports below.
- `git` and `openssl` on the host.
- A domain with three names that point to the public address of the host (of the public host in the two-host form), for example `chat.example.test`, `livekit.example.test` and `turn.example.test`. Each needs an A record, and an AAAA record when the host has IPv6.
- The public IPv4 address of that host.
- Memory: the default limits of all containers add up to 14.4 GB; in the two-host form, to 12.3 GB on the data host and 2.7 GB on the public host. Measured use: the recorder 1.6 GiB for one recording of 1080p, the worker 3.2 GB for a transcription on a CPU (the machine and the model of that measurement are not recorded) and up to 4.1 GiB with the default model `large-v3-turbo` on Docker Desktop for macOS on arm64 (2026-10-16), the media server up to 0.5 GiB. Each limit is a setting in `deploy/.env`.
- CPU: one recording used 2.5 to 3.9 cores of the recorder. The server records two calls at a time. A transcription does not start while a call is recorded.
- CPU limits: Docker creates no container whose CPU limit is above the number of CPUs of its host. `up` stops with the message `range of CPUs is from 0.01 to 1.00, as there are only 1 CPUs available`, with the numbers of the host. The largest default is 6 CPUs, for the recorder; on the public host of the two-host form it is 2, for the media server. On a host with fewer CPUs, set each limit that is above that number to that number in `deploy/.env`. `deploy/check-limits.sh <form file>` compares the limits of a form with the host and prints the line for each of them. A public host with one CPU needs `JUNTO_LIVEKIT_CPUS=1`.
- Disk: the server keeps 5 GiB free on the volume of the recordings and reserves 8 GiB for each recording, so a recording starts only with 13 GiB free. The transcription models need 1.7 GB. An export, an upgrade and a restore need further space for a time (see "Exports", "Upgrade" and "Restore").

### Ports

Open these ports in the firewall of the host with the public address, for IPv4 and for IPv6:

| Port | Used for |
|---|---|
| 443/tcp | The server (HTTPS), the signalling of the media server, and TURN over TLS, selected by server name |
| 80/tcp | Certificate requests of the entry (ACME), and a redirect to HTTPS |
| 7882/udp | Call media |
| 7881/tcp | Call media when a network blocks UDP |
| 3478/udp | TURN |
| 51820/udp | The private link, on the public host of the two-host form only |

Before adding rules, inspect the existing rules (`sudo ufw status numbered` and `sudo iptables -S` on a host with `ufw`). Preserve rules for other services and operator access. Add only missing rules; do not reset the firewall. With `ufw` and IPv6 enabled, these commands add the public rules for both address families:

```sh
sudo ufw allow 80/tcp
sudo ufw allow 443/tcp
sudo ufw allow 7882/udp
sudo ufw allow 7881/tcp
sudo ufw allow 3478/udp
sudo ufw allow 51820/udp    # the public host of two hosts only
```

Check the rules again after adding them. Earlier rules must retain their order within each address family; new IPv4 entries can change the displayed numbers of IPv6 entries. Add the source-specific API rule below as well. An earlier rule that allows port 7880 from any source does not establish that the source-specific rule works; restrict that earlier rule after checking which services use it.

Keep every other port closed. The media server and the entry use the network of the host, so a rule of the host firewall applies to them. Two ports of the media server listen on every address of the host and must stay closed in the firewall: 5349/tcp (TURN without TLS, which only the entry uses) and the UDP ports that TURN allocates. The API port 7880 of the media server listens on the loopback address and on the address of the container network only.

A port that Docker publishes is reachable even when the host firewall has no rule for it (ADR 0003). In these files only the link publishes a port, 51820/udp, which is meant to be public. PostgreSQL, Redis and the server publish no port.

### The API port of the media server and the host firewall

One connection goes from a container to an address of the host: the request to the API of the media server, port 7880 at the address of the host in the network `backend` (`JUNTO_BACKEND_GATEWAY`, 172.31.240.1). In the one-host form the container `server` opens it. On the public host of the two-host form the container `link` opens it, for the server on the data host. For the firewall of the host this is an incoming connection that arrives from the bridge of that network. A firewall that drops incoming connections by default, as `ufw` does, drops it. No rule of the table above allows it, and none may: port 7880 stays closed from outside. Add one rule for the one source address:

| Form | Source | Destination |
|---|---|---|
| One host | 172.31.240.10, the server (`JUNTO_BACKEND_SERVER`) | 172.31.240.1, port 7880/tcp |
| Two hosts, on the public host | 172.31.240.12, the link (`JUNTO_BACKEND_LINK`) | 172.31.240.1, port 7880/tcp |

```sh
sudo ufw allow from 172.31.240.10 to 172.31.240.1 port 7880 proto tcp    # one host
sudo ufw allow from 172.31.240.12 to 172.31.240.1 port 7880 proto tcp    # the public host of two hosts
```

With `firewalld`, Docker puts the bridges of its networks into a zone of its own, which accepts these connections; no rule is needed. To verify on any host: the health route (step 8) states `"media_server":true` when the server reaches the API, and `"media_server":false` when it does not.

The addresses above are the defaults. If `.env` changes `JUNTO_BACKEND_GATEWAY`, `JUNTO_BACKEND_SERVER` or `JUNTO_BACKEND_LINK`, use those addresses in the firewall rule too. The rule is needed on the public host only in the two-host form; the data host needs no inbound rule for this connection.

### Kernel setting of the media host

The media server asks for UDP buffers of 5,000,000 bytes (ADR 0003). On the host that runs `livekit`:

```sh
sudo test ! -e /etc/sysctl.d/90-junto.conf && printf 'net.core.rmem_max=5000000\nnet.core.wmem_max=5000000\n' | sudo tee /etc/sysctl.d/90-junto.conf
sudo sysctl -p /etc/sysctl.d/90-junto.conf
```

The first command refuses to overwrite an existing file. If the file exists, inspect it and preserve any other settings before editing these two values. The second command applies the two values of this file. Check them with `sysctl net.core.rmem_max net.core.wmem_max`. `sysctl --system` would apply every settings file of the host again.

## One host: from an empty host to the first login

1. Get the repository at the release that you install, and go to `deploy/`:

   ```sh
   git clone <address of the repository> junto && cd junto/deploy
   ```

2. Create the settings file with new secrets. `.env` is not tracked by git. The parentheses keep the restrictive file mode inside this command; later checkouts and build inputs keep their usual readable modes.

   ```sh
   (umask 077 && cp env.example .env && ./generate-secrets.sh >> .env)
   ```

   Edit `.env`: set `JUNTO_SERVER_HOST`, `JUNTO_LIVEKIT_HOST`, `JUNTO_TURN_HOST`, `JUNTO_PUBLIC_IP`, `JUNTO_ACME_EMAIL` and `JUNTO_MODELS_DIR`. `env.example` explains every setting. No secret has a default: Compose stops with the name of the variable when one is missing. A secret consists of letters and digits; PostgreSQL, Redis and the media server stop with a message when one has another character.

3. Install the transcription models (ADR 0612). Build the worker image, download the files as your own user, and verify them without a network:

   ```sh
   docker compose -f one-host.yaml build worker
   sudo install -d -o "$(id -u)" -g "$(id -g)" -m 0755 /srv/junto/models
   docker run --rm --user "$(id -u):$(id -g)" --memory 2g --cpus 1 --pids-limit 256 \
       -v /srv/junto/models:/models junto-worker models fetch --dir /models
   docker run --rm --network none --memory 2g --cpus 1 --pids-limit 256 \
       -v /srv/junto/models:/models:ro junto-worker models verify --dir /models
   ```

   The image name `junto-worker` is that of the Compose project `junto`, which `one-host.yaml` names; another project name gives another image name, which `docker compose -f one-host.yaml config --images` states. These two containers are no services of a Compose file, so the commands name their limits. The download is 1.7 GB. The worker's user (10001) reads the directory and cannot write to it. To run without transcripts, set `JUNTO_TRANSCRIBE_COMMAND=` (empty) in `.env`, point `JUNTO_MODELS_DIR` to any empty directory, and add `--scale worker=0` to the `up` command.

   `/srv/junto/models` is an example: use the directory set in `JUNTO_MODELS_DIR` in the directory-creation command and both mounts. Fetch runs as the directory owner, separate from the worker's user. When installing as root, `id` selects user and group 0 for the fetch; verification still uses the image's user 10001. The fetch removes write permission from the model files and directories (ADR 0612).

4. Apply the kernel setting and the firewall rules above, with the rule for the API port of the media server. Check that the three DNS names resolve to the host. Compare the CPU limits with the host; the command prints nothing when every limit fits:

   ```sh
   ./check-limits.sh one-host.yaml
   ```

5. Build and start:

   ```sh
   docker compose -f one-host.yaml up -d --build
   docker compose -f one-host.yaml ps
   ```

   The first build compiles the server, FFmpeg and the worker's FFmpeg and PyAV, and takes several minutes. The entry requests the three certificates at its first start; this needs the ports 80 and 443 and the DNS names.

6. Read the one-time owner code. The server prints it to standard output at each start while it has no owner, and a restart replaces it. This command reads the standard output of the server container alone and shows the code of the last start:

   ```sh
   docker logs "$(docker compose -f one-host.yaml ps -q server)" 2>/dev/null | grep -A 2 "no owner" | tail -n 3
   ```

   If the code is no longer available, issue a new one in the running server container:

   ```sh
   docker compose -f one-host.yaml exec -T server junto-server issue-owner-code
   ```

   This replaces the previous code. After an owner exists, the new code is valid for 60 minutes and gives a device access to the existing owner account; claiming it ends that account's existing sessions (ADR 0114). Keep the code private.

7. Become the owner with a client. In the desktop client (installed as `docs/client-macos.md`, `docs/client-linux.md` or `docs/client-windows.md` describe), add the server `https://chat.example.test` and enter the owner code. With the command-line client of this repository (`cargo build -p junto-client-core --bin junto-cli`):

   ```sh
   junto-cli add https://chat.example.test
   junto-cli claim --name "Your name"      # reads the owner code from standard input
   junto-cli status
   ```

   The first device that presents the code becomes the server owner (ADR 0110). Later logins use the device key: `junto-cli login`.

8. Check the health route. It answers 200 while the server reaches its database; the body states whether it reaches the media server (ADR 0012):

   ```sh
   curl https://chat.example.test/api/v1/health
   ```

## Two hosts

Both hosts get the repository and a `deploy/.env`. The LiveKit key, the LiveKit secret and the Redis password are the same on both hosts; the PostgreSQL password is needed on the data host only.

1. On the data host: `(umask 077 && cp env.example .env && ./generate-secrets.sh >> .env)`. On the public host: `(umask 077 && cp env.example .env)`. Copy the lines `JUNTO_LIVEKIT_API_KEY`, `JUNTO_LIVEKIT_API_SECRET` and `JUNTO_REDIS_PASSWORD` of the data host to the end of the `.env` of the public host, over a channel that you trust.
2. On both hosts: set the names and `JUNTO_PUBLIC_IP` in `.env`. The public host needs `JUNTO_TURN_HOST` and `JUNTO_ACME_EMAIL`; the data host needs `JUNTO_MODELS_DIR`. Then compare the CPU limits with each host: `./check-limits.sh two-hosts-public.yaml` on the public host and `./check-limits.sh two-hosts-data.yaml` on the data host. A public host with one CPU needs `JUNTO_LIVEKIT_CPUS=1` (see "Requirements").
3. Create the key of each end of the link. The private key stays in a volume of its host; the command prints the public key.

   ```sh
   docker compose -f two-hosts-public.yaml run --rm link genkey    # on the public host
   docker compose -f two-hosts-data.yaml run --rm link genkey      # on the data host
   ```

   Put the key that the data host printed into the `.env` of the public host as `JUNTO_LINK_DATA_PUBLIC_KEY`, and the key that the public host printed into the `.env` of the data host as `JUNTO_LINK_PUBLIC_PUBLIC_KEY`. A link container does not start while its line is missing, and its log names the setting.
4. On the public host: the kernel setting, the firewall rules including 51820/udp and the rule for the API port of the media server, then `docker compose -f two-hosts-public.yaml up -d --build`.
5. On the data host: build its worker image, fetch the transcription models as the directory owner, and verify them without a network. Use the directory set in `JUNTO_MODELS_DIR` in place of the example below:

   ```sh
   docker compose -f two-hosts-data.yaml build worker
   sudo install -d -o "$(id -u)" -g "$(id -g)" -m 0755 /srv/junto/models
   docker run --rm --user "$(id -u):$(id -g)" --memory 2g --cpus 1 --pids-limit 256 \
       -v /srv/junto/models:/models junto-data-worker models fetch --dir /models
   docker run --rm --network none --memory 2g --cpus 1 --pids-limit 256 \
       -v /srv/junto/models:/models:ro junto-data-worker models verify --dir /models
   docker compose -f two-hosts-data.yaml up -d --build
   ```

   The image name is for the default Compose project `junto-data`. If you change the project name, use its worker image name from `docker compose -f two-hosts-data.yaml config --images`. Fetch and verification have the same limits and ownership requirements as step 3 of the one-host form. The data host needs outbound connections to the public host: UDP to port 51820 for the link, and what a client of a call needs, because the recorder connects to the media server on its public name: TCP to port 443, UDP to the ports 7882 and 3478, and TCP to port 7881.
6. On the data host, read the owner code and complete login and the health check as in steps 6–8 of the one-host form, using `two-hosts-data.yaml`. To issue a replacement code:

   ```sh
   docker compose -f two-hosts-data.yaml exec -T server junto-server issue-owner-code
   ```

The server is unavailable while the link is down, because the entry reaches the server through it. Each link container ends after `JUNTO_LINK_RESTART_AFTER` seconds without a handshake (300 on the data host, 900 on the public host), and Docker starts it again. Set `JUNTO_LINK_NOTICE_URL` in the `.env` of each host to an address that accepts an HTTP `POST` with a plain text body, such as an ntfy topic, to receive one notice when the link of that host goes down and one when it is up again. On 2026-10-16, calls continued through a 30-second link loss on two Linux hosts, and health recovered after the link returned. The recording ended `partly_failed`: six validated files covered the composite, three microphones and two shares, with three failed segments (two `recorder_lost`, one `recorder_error`). The recorder's media path uses the public address, but its Redis control path uses the private link. A short link loss can therefore interrupt recording jobs even when the call continues; complete uninterrupted recording is not guaranteed (ADR 0003, ADR 0601, ADR 0604).

Each connection of a client to the server is one process of each link container, and a link container forwards at most 1408 of them with its default limit of 2048 processes. A server for more devices sets a larger `JUNTO_LINK_PIDS` in the `.env` of both hosts; the added processes go to the connections of clients (ADR 0003, ADR 0015).

## Recordings on a second host

The main host is installed as the one-host form, with `main-host.yaml` in place of `one-host.yaml` and without the transcription models. The recordings host needs Docker, the processors, memory and disk of the recorder and the worker (see "Requirements"), and outbound connections to the main host: UDP to port 51820, and what a client of a call needs (step 5 of "Two hosts"). The main host opens 51820/udp in addition to the ports of the one-host form.

The kernel of the main host needs the NFS client, which the kernels of the usual distributions have as a module. The container `share` of the main host has the capability `SYS_ADMIN` and no AppArmor profile, because a mount needs both. It listens on no port and runs one script.

1. On both hosts: write `deploy/.env` as in steps 1 and 2 of "Two hosts". The main host has the place of the public host and also needs `JUNTO_POSTGRES_PASSWORD`; the recordings host has the place of the data host and does not need it. Compare the CPU limits with each host with `./check-limits.sh`.
2. Create the key of each end of the link, and put each public key into the `.env` of the other host, with the setting names of "Two hosts":

   ```sh
   docker compose -f main-host.yaml run --rm --no-deps link genkey          # JUNTO_LINK_PUBLIC_PUBLIC_KEY on the recordings host
   docker compose -f recordings-host.yaml run --rm --no-deps link genkey    # JUNTO_LINK_DATA_PUBLIC_KEY on the main host
   ```

3. On the main host: `docker compose -f main-host.yaml up -d --build`. The server is available from here on. It states that the recordings are not available.
4. On the recordings host: install the transcription models as in step 5 of "Two hosts", with the file `recordings-host.yaml` and the image `junto-recordings-worker`, then `docker compose -f recordings-host.yaml up -d --build`.
5. On the main host, the health route states `"recordings_reachable": true` within some seconds:

   ```sh
   curl -s https://chat.example.test/api/v1/health
   ```

To change a server of the one-host form into this form, keep its `.env`, add the lines of the link, stop it with `docker compose -f one-host.yaml down` (without `-v`) and go on with steps 1 to 3: both files use the same project and the same volumes for the database and the attachments. The files of earlier recordings stay in the volume `junto_recordings` of the main host. Copy its content to the recordings host with the numbers of the owners **before** step 4 starts the recordings host for the first time. The server takes a recording whose files it does not find there for lost. Check the copy before you delete the volume:

```sh
# On the main host.
docker run --rm --network none --memory 256m --cpus 1 --pids-limit 64 --user 0 -v junto_recordings:/from:ro \
    --entrypoint tar junto-server --numeric-owner -C /from -cf - . > recordings.tar
# On the recordings host, before "up" of step 4. "init" creates the volume.
docker compose -f recordings-host.yaml build
docker compose -f recordings-host.yaml run --rm init
docker run --rm -i --network none --memory 256m --cpus 1 --pids-limit 64 --user 0 -v junto-recordings_files:/files \
    --entrypoint tar junto-recordings-share --numeric-owner -C /files/recordings -xpf - < recordings.tar
```

What happens while the recordings host is off, or the link is down:

- Messages, calls, files of messages and the transcripts that exist work as always. "Record" is disabled and states the reason, and the files of recordings answer `503 recordings_unavailable`.
- A recording that runs goes on for 60 seconds and then ends with the reason `host_unreachable`. Its files are processed when the host is back. Stop the recordings before you turn the host off: the recorder finishes its files only while it runs.
- Processing, transcripts and deletions of files wait, and are done when the host is back.

The server processes the files of a recording over the link. A recording of one hour needed about six times its size in traffic (ADR 0617).

Each host has its own backup. `deploy/backup.sh main-host.yaml <directory>` on the main host works while the recordings host is off, and does not have the files of the recordings: `left-out` names them with `on_another_host`, and `deploy/restore.sh main-host.yaml <directory>` does not touch them. On the recordings host, back up the directory of the recordings with a program of your choice; it reads the files while the containers run:

```sh
docker run --rm --network none --memory 256m --cpus 1 --pids-limit 64 -v junto-recordings_files:/files:ro \
    --entrypoint tar junto-recordings-share --numeric-owner -C /files -cf - recordings > recordings.tar
```

A directory that the server deleted during that copy can be in it. After a restore of either part, "Directories that the database does not name" lists what does not belong together. The server never removes such a recording on the recordings host, because it can be the only copy of a recording that is newer than the backup. Delete it there yourself when you do not want it.

## TLS

The entry (Caddy with its layer-4 module) obtains one certificate for each of the three names from a public certificate authority with ACME and renews them by itself. It keeps the certificates and its ACME account key in the volume `entry-data`. `JUNTO_ACME_EMAIL` is the contact address that the authority gets.

A connection with the TURN name is ended at the entry and passed to the media server as plain TCP on the loopback address. The other two names are HTTP sites that the entry forwards. The entry does not forward `/internal/` and `/recording-layout/` of the server; only the media server and the recorder call them, from inside.

Known limit as of 2026-10-16: a Linux client restricted to TCP 443 and DNS could not join through TURN over TLS. Its WebRTC dependency rejected the valid public certificate with `unknown certificate authority`; the same Linux image's system TLS verifier accepted the chain and name. The pinned WebRTC build lacks the ISRG root in its compiled certificate set and has no Linux system-trust fallback. Direct media worked. Linux calls on networks that permit only TCP 443 remain unsupported until certificate trust is corrected and this path passes a new test (ADR 0004).

The server itself has no TLS. It is reachable only through the entry, and it accepts a login only for the origin `https://<JUNTO_SERVER_HOST>` (ADR 0117).

## Trial on one machine

`local.yaml` starts every container except the entry on one machine, with all ports on the loopback address. It needs the four secrets and `JUNTO_MODELS_DIR` in `.env`. The optional settings of `env.example` whose comment names the form `local` apply to it too, as do the memory and CPU limits of "Limits of the containers" and `JUNTO_LOG_MAX_SIZE`; the four `JUNTO_LOCAL_*` ports are needed when the default ports 8080, 7880, 7881 (TCP) and 7882 (UDP) are in use. It does not read the three names, `JUNTO_PUBLIC_IP`, `JUNTO_ACME_EMAIL`, the settings of the container network or those of the private link. It needs no DNS name, no firewall rule and no kernel setting. Its Compose project is `junto-local`, so its built images are `junto-local-server`, `junto-local-init` and `junto-local-worker`.

The machine is a Linux host with Docker Engine, or a Mac with Docker Desktop. On 2026-10-16 the trial ran on Docker Desktop for macOS, with Docker Engine 29.2 and Compose 5.0, 8 CPUs and 7.65 GiB of memory for its virtual machine. A memory limit is an upper bound and reserves nothing, so the defaults, which add up to 14.4 GB, start on that machine; a recording and a transcription do not run at the same time (see "Requirements"). Measured there: the recorder used up to 1.1 GiB for a recording of two people with two shares, and the worker up to 4.1 GiB for the transcription of its two microphone files of 85 seconds with the default model, below its limit of 6 GB (see "Requirements").

1. Create the settings file with new secrets, and set `JUNTO_MODELS_DIR` to a directory of your user, for example `/Users/<you>/junto-models` on a Mac:

   ```sh
   (umask 077 && cp env.example .env && ./generate-secrets.sh >> .env)
   ```

2. Install the transcription models as in step 3 of "One host", with the file `local.yaml` and the image `junto-local-worker`. A directory of your user needs no `sudo`:

   ```sh
   docker compose -f local.yaml build worker
   install -d -m 0755 /Users/<you>/junto-models
   docker run --rm --user "$(id -u):$(id -g)" --memory 2g --cpus 1 --pids-limit 256 \
       -v /Users/<you>/junto-models:/models junto-local-worker models fetch --dir /models
   docker run --rm --network none --memory 2g --cpus 1 --pids-limit 256 \
       -v /Users/<you>/junto-models:/models:ro junto-local-worker models verify --dir /models
   ```

   On Docker Desktop for macOS, `ls` on the Mac shows the model directories with mode 0755 after the fetch; inside a container they have mode 0555, which is what the worker sees. The files have mode 0444 on both sides.

3. Compare the CPU limits with the machine (`./check-limits.sh local.yaml`), then build and start:

   ```sh
   docker compose -f local.yaml up -d --build
   docker compose -f local.yaml ps
   ```

4. Read the owner code, and become the owner. In the desktop client, type `http://127.0.0.1:8080` into "Add server", with `http://`: an address without a scheme is taken as `https://`, which this form does not answer. Then enter the owner code in the dialog of the server. With the command-line client, `junto-cli add http://127.0.0.1:8080` and `junto-cli claim --name "Your name"`, as in step 7 of "One host". With `JUNTO_LOCAL_PORT` set, use that port in the address.

   ```sh
   docker logs "$(docker compose -f local.yaml ps -q server)" 2>/dev/null | grep -A 2 "no owner" | tail -n 3
   ```

5. Check the health route: `curl http://127.0.0.1:8080/api/v1/health` answers 200 with `"media_server":true`.

To remove the trial: `docker compose -f local.yaml down -v`, then `docker image rm junto-local-server junto-local-init junto-local-worker`, and remove the model directory. The fetch left its files and directories without write permission, so give it back first: `chmod -R u+w <model directory> && rm -r <model directory>`.

A client on another machine cannot log in to this form: the server accepts `http` origins for a loopback address only. `deploy/tests/smoke.sh` starts this form with new secrets, checks it and removes it. `deploy/tests/recording.sh` records a call in this form with test participants and checks the video, the audio files, the transcript and the downloads (ADR 0910).

## Recordings

The recorder loads the layout page of a recording from the server, at `http://server:8080/recording-layout/` on the container network. The page is built into the server image, and the image sets `JUNTO_RECORDER_LAYOUT_DIR` to its directory (ADR 0014, ADR 0615). The entry does not forward that path. Nothing is to be installed for it.

- The recorder container holds the key and the secret of the media server and the password of Redis. It runs without a capability, and it is not on the network of the database (ADR 0020).
- A recording starts only with 13 GiB of free space on the volume of the recordings: 8 GiB for the recording above a reserve of 5 GiB (ADR 0605). A start with less is answered with `storage_low`. The health route states `storage_low` only at 5 GiB or less.
- The files of a recording are below the volume `recordings`: `<recording>/<segment>.mp4` for the video and `<recording>/<segment>.ogg` for each audio track. A removal of the recording through the API deletes its directory.
- When the recorder container ends during a recording, its restart rule starts it again, its start script saves the partial audio files, and the server continues the recording in new files. The recording then has the state `partly_failed`, with a video after the loss and, when the recorder had written a piece of the video before the loss, a video before it (ADR 0601).
- `docker compose -f <form file> stop recorder` during a recording ends the jobs of the recorder and finishes their files. The server asks for new jobs; while no recorder runs, it ends the recording with `recorder_lost` after three failed requests for each track, about two minutes after the stop, and the recording is `partly_failed` with the files from before the stop (ADR 0601).
- When the recorder stayed stopped until a recording that it had lost was removed, its next start saves the partial audio of that recording to `rescued/<job>/` on the volume of the recordings. No recording uses that directory. The server deletes it at a maintenance pass when its last change is more than 24 hours ago (ADR 0606). A pass runs every minute and examines 50 entries below `rescued/`, and it deletes nothing while a backup holds deletions back.

## Logs and health

- `docker compose -f <form file> ps` shows the state and the health of each container. Every container except `worker` and `init` has a health check.
- The health check of the server container is the command `junto-server health`. It asks the health route of the server in the same container (ADR 0012).
- `docker compose -f <form file> logs <container>` shows the log. Docker keeps five files of 10 MB per container (`JUNTO_LOG_MAX_SIZE`).
- The server writes structured log records to standard error and the owner code to standard output.
- Keep the log level of the recorder above `debug`: its debug log contains the room token of the recorder (ADR 0003).

## Exports

A person with the permission exports a channel or a direct conversation as one ZIP file (ADR 0411). The server writes the files below the volume `exports` (`JUNTO_EXPORTS_DIR` in the container, set by the Compose files). Nothing is to be installed for it.

- An export is kept for 7 days. An account has at most 3 exports that wait or are written, and 10 stored exports. The server writes one export at a time.
- The storage guard (ADR 0605) applies to exports: a request is answered with `storage_low` while the free space of the volume is at or below 5 GiB, and an export reserves the bytes of its file before it writes them. While it is written, an export needs up to twice its size.
- The reservations of recordings, uploads and exports are one sum. The volumes of a host are on one file system unless the host places them elsewhere, so the three share its free space, and the guard counts them together.
- Exports are not in a backup, and a restore deletes them: they are copies of content that the backup holds, and a person asks for an export again.

## The database users

PostgreSQL has two users in a deployment (ADR 0022):

- `junto_server` is the role of the server. It may log in and create a database, and has no other attribute. It owns the database `junto` and every table in it. The server needs both rights for the copy before a migration (ADR 0018). Its password is `JUNTO_POSTGRES_PASSWORD`.
- `junto` is the first user of the PostgreSQL container and has every right. It connects through the socket inside that container only: the access rules in `deploy/images/postgres/pg_hba.conf` let no other role than `junto_server` connect over the network. The scripts of `deploy/` and the `psql` commands of this document use it, as `docker compose -f <form file> exec postgres psql -U junto -d postgres`. They name the database `postgres`: the role of the server owns the database `junto` and can change what a name means in it, so the first user reads nothing there except through `deploy/images/postgres/server-role.sql`, which reads names of the system schema only.

The PostgreSQL image creates the role when it creates the data directory, with `deploy/images/postgres/server-role.sql`. A deployment that an earlier release created does not have it; see "The database user of an earlier release".

## Backup

`deploy/backup.sh` makes a backup while the server runs:

```sh
deploy/backup.sh one-host.yaml /srv/junto-backups/2026-10-11
```

It runs on the host that has the data (`one-host.yaml`, `two-hosts-data.yaml` or `main-host.yaml`), and it needs the container `postgres` to run. Its steps (ADR 0018, ADR 0021):

1. `junto-server schema-version` states the schema of the server binary, which the script writes into the file `schema`. `junto-server unnamed-files --remove` deletes the directories that no row of the database names and that were last changed more than 24 hours ago (see "Directories that the database does not name").
2. `junto-server backup-begin`: from here on the server deletes no directory of an attachment or of a recording.
3. `pg_dump` writes the database (`database.dump`, the custom format).
4. `junto-server backup-files` lists the directories that this copy of the database names. The script writes the ones that exist into `files.tar`, and checks that the archive holds each of them.
5. `junto-server backup-end`: the server deletes files again. The command fails when the backup ended by itself during the copy, and the script then writes no backup.
6. The script adds a copy of `.env` (`env`), the file `left-out` and the checksums (`SHA256SUMS`).

The commands of the server binary run in the container of the server while it runs, and in a container of the server image while it is stopped. The script makes no backup when that image has another schema than the database, which is the case when the image was built from another release while the server was stopped: the commands of a release are written for its own schema. Build the image in the checkout of the release that ran.

Nobody is interrupted. A file that a person deletes during the backup stays on the disk until step 5. A backup that ends with a failure removes what it wrote and tells the server that it ended. A backup that is ended by force holds deletions back for 24 hours at most. The server ends a backup by itself after 24 hours; a copy that takes longer fails.

`left-out` names what the list of the server names and the archive does not hold, one directory per line: `skip <directory> upload_not_complete`, `skip <directory> recording_runs` and `skip <directory> files_are_processed` for an upload or a recording that had not ended, and `absent <directory>` for a directory that is not on the disk. The script prints the number of both. For a backup with every recording, wait until no recording runs. A recording that failed has no file and no line.

The exit code is 0 for a backup, and 4 for a backup that was written although the directory of a complete attachment or of a finished recording is not on the disk: `left-out` has a line `absent attachments/<directory>` or `absent recordings/<directory>` for it. That is a loss of a file on the host, not a state of the server. Every other code means that no backup was written.

`tar` can print that a file changed or went away while it was read. The server writes the parts of a running upload and the directories of a transcription run beside complete files; a complete file does not change. A backup fails when the directories hold something that is not a file or a directory, such as a link: the server writes none, and a restore refuses it.

The directory of the backup contains every secret of the deployment and is readable for its owner only. Store it accordingly, and store a copy on another machine.

Not in the backup: the exports, the certificates of the entry, the keys of the link, and the copy of the database from before a migration. The entry requests new certificates, and new link keys are created as in the installation.

## Restore

A backup is restored with the release that wrote it. On a host with the repository at that release:

```sh
cp /srv/junto-backups/2026-10-11/env deploy/.env
# Select prebuilt images of the release that wrote the backup.
printf '\nJUNTO_SERVER_IMAGE=junto-server:release\nJUNTO_INIT_IMAGE=junto-init:release\n' >> deploy/.env
deploy/restore.sh one-host.yaml /srv/junto-backups/2026-10-11
(cd deploy && docker compose -f one-host.yaml up -d)
```

`JUNTO_SERVER_IMAGE` and `JUNTO_INIT_IMAGE` in `.env` or the environment are required for a restore. They name existing server and init images of the release that wrote the backup. The restore uses these explicit references even under a different Compose project name. Ordinary installation builds keep their project-derived image names when these settings are absent. Use distinct tags when building server and init: Compose builds them in parallel, and concurrent exports to one tag can fail.

Provide the images before running `restore.sh`. To reuse the exact images of an original deployment, obtain their image IDs and put those IDs in the restore settings; this also works when their tags have since changed:

```sh
docker inspect --format '{{.Image}}' "$(docker compose -p junto -f one-host.yaml ps -q server)"
# In the restore settings: JUNTO_SERVER_IMAGE=sha256:<the printed server image ID>
docker inspect --format '{{.Image}}' "$(docker compose -p junto -f one-host.yaml ps -a -q init)"
# In the restore settings: JUNTO_INIT_IMAGE=sha256:<the printed init image ID>
```

On another host, save the release images with `docker image save --output release-images.tar junto-server:release junto-init:release`, transfer the archive, and load it with `docker image load --input release-images.tar`. If the images are unavailable, an explicit build is a separate preparation step in the checkout of the backup release: `(cd deploy && docker compose -f one-host.yaml build server init)`. This command uses the distinct tags set by `JUNTO_SERVER_IMAGE` and `JUNTO_INIT_IMAGE`. Fetch the pinned dependencies with `(cd deploy && docker compose -f one-host.yaml pull postgres recorder)`.

For an isolated restore, set `COMPOSE_PROJECT_NAME=junto-restore` for both the restore and subsequent Compose commands, and use separate settings with nonconflicting addresses and ports. Keep `JUNTO_SERVER_IMAGE` and `JUNTO_INIT_IMAGE` pointing at the original release images; no project-specific image aliases are needed. Prepare images for the other services separately before starting the whole deployment after the restore.

For a later upgrade, set `JUNTO_SERVER_IMAGE` and `JUNTO_INIT_IMAGE` to distinct tags for the new release before its explicit build. An image ID selects an existing image.

`restore.sh` builds and pulls no image. It first verifies the checksums and refuses an archive that `backup.sh` did not write: one with a member outside the two directories, or with a link. It requires the server/init, PostgreSQL and recorder images to exist locally before starting even the schema-check container. A missing image names a load, build or pull command and exits before any container or data changes. The script applies `restore-images.yaml`, which removes the server and init build definitions; every start also forbids pulls.

It compares the file `schema` of the backup with the answer of `junto-server schema-version` of the selected server image, and refuses a backup of a newer and of an earlier schema; its message names both numbers. The same image runs staging. Until here no container is stopped. Then it stops `server`, `worker` and `recorder`, ends a container that an earlier run of the script left, and works in two steps (ADR 0021):

1. Staging. A new database `junto_restore` is created. The role `junto_server` is created when the database server does not have it, gets the password of `.env`, and becomes the owner of that database (ADR 0022). The role loads the dump. `junto-server restored` gives that database a new epoch of the event stream, so that every client loads a new snapshot (ADR 0010), and removes its exports and its running backup, and the archive is unpacked into a staging directory of each volume. When one of these fails, the database and the files of the host are as they were; the role of the server can have the password of `.env` then.
2. Replacement. The database `junto` is deleted, the staged files take the places of the files, and `junto_restore` gets the name `junto`. What belonged to the replaced data is deleted: the exports, the transcription jobs in the spool, the partial files in the temporary directory of the recorder, and the copy of the database from before a migration.

The volumes need free space for a second copy of the files, and PostgreSQL for a second copy of the database, until step 2.

During step 2, after its first action, no database `junto` exists. When the script is interrupted there, the server does not start, and its log states `database "junto" does not exist`. Run the restore again: every run restores everything from the backup. A run that fails reads the state of the database server and states which of these cases holds.

A backup of another release than the checkout is refused: the command `restored` accepts the schema of its own release only, and a server that is older than the database does not start (ADR 0005). Check out the release of the backup, restore, and upgrade. A backup that the first release with the backup commands wrote has no file `schema`. The script then learns the schema in step 1, from `junto-server restored`, and ends there with the message of the server when the release differs; nothing is replaced.

The archive can hold a directory that its database does not name: an upload that ended, or a recording that was finished, between the steps 3 and 4 of the backup. After the replacement the script runs `junto-server unnamed-files` and prints these directories. No route returns them. See "Directories that the database does not name".

### Directories that the database does not name

A restore and the way back after an upgrade can leave a directory of an attachment, of a recording or of an export that no row of the database names. `junto-server unnamed-files` lists them, and with `--remove` deletes them (ADR 0018):

```sh
docker compose -f one-host.yaml exec server junto-server unnamed-files
docker compose -f one-host.yaml exec server junto-server unnamed-files --remove
```

- `unnamed <directory>`: no row names the directory, and its last change is more than 24 hours ago. With `--remove` the line is `removed <directory>`.
- `skip <directory> changed_recently`: no row names the directory, and it was changed in the last 24 hours. The command does not delete it. The server writes the row of an upload before it creates the directory, and the 24 hours are a second condition that does not depend on that order: the command never deletes a directory that the server is writing. A restore gives each directory the time of its last change before the backup, so the directories of a backup that is older than one day are `unnamed` at once.
- `skip <directory> on_another_host` and `skip recordings host_not_reached`: the recordings are on a recordings host. `--remove` does not delete them there, and while that host is off the command does not read them.
- The command deletes nothing while a backup holds deletions back.

`deploy/backup.sh` runs the removal at the start of each backup and prints what was removed. A host with regular backups needs no further step.

## Upgrade

The server is never updated automatically (ADR 0005). An upgrade is a new checkout of the repository and a new build.

0. While the running release serves, run the check of the new release against its database. Build the server image of the new release in a second checkout under another project name, and run it from the checkout that runs:

   ```sh
   # in the checkout of the new release, with the same .env
   docker compose -p junto-next -f one-host.yaml build server
   # in the checkout that runs
   JUNTO_SERVER_IMAGE=junto-next-server docker compose -f one-host.yaml run --rm --no-deps server check-upgrade
   ```

   The command lists each case that the new release needs a decision on, and ends with the code 3 while one waits. Release 0.3.0 removes the workspace permission rules of single members: each rule of a member becomes a role of that member, and the check lists every member who would gain a permission that a rule denies now, every member with "Manage roles" who would stand above the role made from the rule of a member who stands at or above them now, every former member who keeps a rule, and every workspace or member that would hold more roles than the server allows. Handle each case in the running release and run the check again until it lists none. The new server does not start while a case waits, and then makes no copy of the database and changes nothing (ADR 0301).

1. Stop the server, so that no recording can start, and check that none runs. The command ends with the code 3 while one does; then start the server again (`docker compose -f one-host.yaml start server`), end the recording and repeat. Do not stop, restart or replace the recorder during a recording: the recording then ends as `partly_failed`, with the files up to the stop (ADR 0601).

   ```sh
   docker compose -f one-host.yaml stop server
   docker compose -f one-host.yaml run --rm --no-deps server check-upgrade
   ```

2. Make a backup with `deploy/backup.sh`. The server stays stopped, so the backup holds everything up to the upgrade. When the script states that directories are not in the backup, read `left-out`: for a line `skip <directory> files_are_processed`, start the server, wait until the recording is `ready`, and repeat from step 1.
3. Check the free space for the copy of step 6: the size of the database, on the file system of the volume `postgres`. The storage guard does not count this space.

   ```sh
   docker compose -f one-host.yaml exec postgres psql -U junto -d postgres -Atc "select pg_size_pretty(pg_database_size('junto'))"
   ```

4. Get the new release and compare `env.example` with your `.env` for new settings.

   ```sh
   git fetch && git checkout <new release>
   ```

5. Only when the deployment was created by a release in which the server connected as the user `junto`: run `deploy/database-user.sh one-host.yaml` (see "The database user of an earlier release").
6. Build and start. When the release has a migration, the server first copies the database to `junto_before_<number>` on the same PostgreSQL server, then applies the migrations (ADR 0018). Its log names the copy. A database without installed server state gets no copy: with the default `JUNTO_MIGRATION_COPY=database`, every start on it, the first start of a new installation as well as a restart of an interrupted first installation, logs `no installed server state exists: the migrations are applied without a migration copy`, even while an old connection remains open. A marker on a database with installed state is cleared with a warning and the ordinary copy is made.

   ```sh
   docker compose -f one-host.yaml up -d --build
   docker compose -f one-host.yaml ps
   docker compose -f one-host.yaml logs --no-log-prefix server | grep junto_before_
   ```

The server is unavailable from step 1 until the build of step 6 has ended. To shorten that time, build the new images in a second checkout of the repository before step 1, under another project name: `docker compose -p junto-next -f one-host.yaml build`. The images then have the names `junto-next-...`, the images of the release that runs keep their names for the steps 1 and 2, and the build of step 6 takes its layers from the build cache. Remove the images `junto-next-...` afterwards.

In the two-host form, upgrade the public host first when the release changes the media server or Redis; calls end while those two restart.

The server keeps one copy. The upgrade that follows a finished one replaces it. To free the space earlier, when the new release works: `docker compose -f one-host.yaml exec postgres dropdb -U junto junto_before_<number>`.

### The database user of an earlier release

In the first releases the server connected to PostgreSQL as `junto`, the first user of the container, which has every right and owns the database and its tables. From this release on the server connects as `junto_server` (see "The database users"). PostgreSQL does not let the first user lose its rights, so the deployment gets the new role, once, in the checkout of the new release and with the server stopped:

```sh
deploy/database-user.sh one-host.yaml
```

The script starts `postgres` with the Compose file of the checkout, creates the role `junto_server` with the password of `.env`, and makes it the owner of the database `junto`, of each copy from before a migration, and of the tables, views, sequences, routines, types and schemas that `junto` owns in them. Each database changes in one transaction. A second run changes nothing. A role that the operator gave to `junto_server`, and a right that the operator granted to it, stay.

To learn whether a deployment needs the step: `docker compose -f one-host.yaml exec postgres psql -U junto -d postgres -Atc "select count(*) from pg_roles where rolname = 'junto_server'"` prints `0`.

Without the step the server of the new release does not start, and its log states `password authentication failed for user "junto_server"`. `deploy/backup.sh` states the missing role and makes no backup. `deploy/restore.sh` needs no step: it creates the role for the restored database.

The way back to an earlier release needs no step for the users. The Compose file of that release starts PostgreSQL without the access rules of this release, and its server connects as `junto`. `deploy/upgrade-undo.sh` gives the role that the server of its checkout connects as the password of `.env`, because a change of the secret in this release changes the password of `junto_server` only.

### When the server does not start after an upgrade

The container of the server starts again and again while its start fails. Stop it, then read the log:

```sh
docker compose -f one-host.yaml stop server
docker compose -f one-host.yaml logs --no-log-prefix --tail 20 server
```

- `password authentication failed for user "junto_server"`: the deployment was created by an earlier release and does not have the role of the server, or the password of `.env` is not the one of the role. See "The database user of an earlier release" and "A changed secret".
- `the copy of the database before the migration could not be made`: nothing was migrated. The log states the message of PostgreSQL after it. Busy-source failures are retried for 30 seconds (the final PostgreSQL wait can add five seconds); stop the old server, close other sessions, and start again after pending statements finish. The copy needs that no other program is connected to the database `junto` (close every `psql` session), free disk space, and a role of the server that owns the database and may create one. `deploy/database-user.sh` gives the role `junto_server` both again. `JUNTO_MIGRATION_COPY=none` in `.env` starts the upgrade without a copy; then the backup of step 2 is the only way back.
- `a database with the name junto_before_<number> exists and does not have the comment of a copy of this database`: the server did not make that database, or a version of the server before this release was stopped while it made its copy. The server does not replace it. Give it another name or delete it (`docker compose -f one-host.yaml exec postgres dropdb -U junto junto_before_<number>`), and start again.
- `a database with the name junto_making_<number> exists, and this server did not record that it made it`: the same for the name under which the server creates its copy. A start that was stopped while it made the copy leaves such a database, and the next start deletes it when the comment of the database `junto` names it. After a way back that comment is on `junto_undone`, and the database is deleted by hand.
- `must be owner of`: an earlier release, in which the server connected as `junto`, created a table after the role of the server got the database. Run `deploy/database-user.sh` again.
- `a recording is starting or runs`: start the earlier release, end the recording, and repeat.
- `database migration failed`: go back as described below, and report the message. The migrations before the failed one stay applied. The comment of the database then states `junto: an upgrade of this database has not finished. junto_before_<number> is the copy from before the upgrade`, and a further start keeps that copy and makes no other: `docker compose -f one-host.yaml exec postgres psql -U junto -d postgres -Atc "select shobj_description(oid, 'pg_database') from pg_database where datname = 'junto'"`.

### The way back after an upgrade

To the copy, when the upgrade failed or the new release was found wrong before the server deleted files:

```sh
git checkout <earlier release>
deploy/upgrade-undo.sh one-host.yaml
(cd deploy && docker compose -f one-host.yaml up -d --build)
```

`upgrade-undo.sh` runs in the checkout of the earlier release. It stops the server and the worker, builds the server image of the checkout, gives the database role of that server the password of `.env`, and runs `junto-server new-event-epoch` on the copy, so that every client loads a new snapshot: the clients hold positions of events that the copy does not have (ADR 0010). Then it gives the copy the name `junto` and keeps the database that the new release changed as `junto_undone`, in one transaction. A failure before that transaction changes no name, and the script can be run again. Everything that was written after the upgrade is in `junto_undone` only. The script names the command that deletes `junto_undone`, and it changes nothing while a `junto_undone` of an earlier way back exists.

A checkout that is older than the script does not have it, and a checkout with an earlier form of the script does not read the comment of the database. Copy `deploy/upgrade-undo.sh` of the newer release into `deploy/` of that checkout before the script is run.

Without a name, the script takes the copy that the comment of the database names. The server writes that comment before the first migration and removes it after the last one, so it is there after an upgrade that failed. Without that comment the script takes the one database `junto_before_<number>` that has the comment of the server. A second argument names another one.

The copy is the database from before the first migration of the upgrade, also when the upgrade failed in a later migration and the server was started again: a start that finds an upgrade that has not finished keeps the copy and makes no other (ADR 0018).

The copy holds the database and no file. An attachment or a recording that was deleted after the upgrade is not brought back, and the earlier release then names a file that does not exist. In that case, and when the copy was deleted, restore the backup of step 2 with the checkout of the earlier release (see "Restore").

A directory that was written after the upgrade stays on the disk, and no row of the copy names it. When the server of the earlier checkout has the command, the script runs `junto-server unnamed-files` after the renames and prints these directories (see "Directories that the database does not name"). A release before that command prints its usage, and the directories stay.

## A changed secret

- `JUNTO_POSTGRES_PASSWORD` is stored by PostgreSQL at its first start, as the password of the role `junto_server`. When the line in `.env` no longer matches, the server does not start and its log states `password authentication failed for user "junto_server"`. To change the password, change it in the database first, then in `.env`, then run `up -d`. `psql` asks for the new value, so that it is not part of a command line: `docker compose -f <form file> exec postgres psql -U junto -d postgres -c '\password junto_server'`. Use letters and digits only.
- `JUNTO_LIVEKIT_API_KEY`, `JUNTO_LIVEKIT_API_SECRET` and `JUNTO_REDIS_PASSWORD` are read at each start. Change them in `.env` (on both hosts in the two-host form) and run `up -d`. Calls end when the media server restarts.

## Removal

```sh
docker compose -f one-host.yaml down          # stops and removes the containers; the data stays
docker compose -f one-host.yaml down -v       # also deletes every volume: database, files, certificates
docker image rm junto-server junto-init junto-worker
```

In the two-host form, on each host:

```sh
docker compose -f two-hosts-data.yaml down -v      # on the data host
docker image rm junto-data-server junto-data-init junto-data-worker junto-data-link
docker compose -f two-hosts-public.yaml down -v    # on the public host
docker image rm junto-public-link
```

In the form with a recordings host, `docker compose -f recordings-host.yaml down -v` on the recordings host deletes the recordings. On the main host, `docker compose -f main-host.yaml down -v` deletes the other data; unmount `/srv/junto/recordings-host/files` afterwards, because the mount outlives its container.

Then remove the model directory (`chmod -R u+w` first: the fetch left its files and directories without write permission), `/etc/sysctl.d/90-junto.conf`, the firewall rules and the DNS records. `down -v` cannot be undone.

The images that were pulled stay; `docker compose -f <form file> config --images` names the images of a form, before `down`. The layers of the builds stay in the build cache of Docker. `docker buildx du` shows it, and `docker builder prune` deletes the unused cache of every project of the host.

## Verification and remaining limits

On 2026-10-16 the two-host form ran on two Linux hosts with a public entry:

- ACME issued public certificates for all three names. Chain and hostname verification, HTTPS reachability and HTTP redirects passed. TURN certificate verification passed independently with TLS 1.2 and TLS 1.3; the Linux TCP-443-only call failed for the trust limitation in "TLS" (ADR 0004).
- First-owner claim, stored-key login, message send/read, voice join, the advertised public media address and health passed.
- Three synthetic publishers and two subscribers exchanged five audio and five video tracks. One 1080p H.264/AAC composite and five Opus audio files were downloaded, matched their stated sizes and passed full decode. CPU transcription reached `ready` with the expected speech. This was a short synthetic call, not a capacity or endurance measurement.
- A backup and an isolated restore on the data host preserved every original audit row, all other table counts and all stored-file checksums. The restored server was healthy and added the one expected `event_epoch_renewed` audit row. The temporary restore runtime was removed without changing the running deployment's containers or images (ADR 0021).
- A 30-second link loss kept every subscriber track arriving; the link and public health recovered. The recording ended `partly_failed` with six validated files and three failed segments, as described in "Two hosts".
- The public services ran on a one-CPU host with `JUNTO_LIVEKIT_CPUS=1`. `check-limits.sh` rejected the default beforehand, and Docker refused a separate container with a two-CPU limit.
- Model fetch and offline verification ran with the documented 2 GiB memory, one CPU and 256-process limits. Fetch ran as the directory owner, root in this installation; verification ran as the worker image's user.
- The recorder ran without capabilities under the Linux host's existing container security profile. This does not establish compatibility with every seccomp or AppArmor profile (ADR 0020).

On 2026-10-16 the trial on one machine was installed with "Trial on one machine" on Docker Desktop for macOS, with the default transcription model, and two windows of the desktop client went through its first use (ADR 0902): the owner code, an invite for one use, messages with a change and a deletion, a thread, a call, two screen shares, a recording with known speech, the download of its three files, the transcript, search for a message and for a spoken word, and a second start of both profiles. The recording was `ready` with three segments and no failed one; the composite video and both microphone files decoded completely; the transcript had the words of each person under that person's name. The windows were real macOS windows driven by the test target `rehearsal`, with synthetic sound, camera and screen; that run does not cover the run loop of the application, real devices, a packaged application or a second machine.

Remaining limits:

- The public one-host form has only been started on one machine with certificates signed by the entry (`deploy/tests/one-host.sh`); no public one-host call or recording has been verified. The earlier same-machine test of the two-host files remains in `deploy/tests/two-hosts.sh`.
- The form with a recordings host has run on one machine only, as two projects joined by the link (`deploy/tests/recordings-host.sh`), without the entry.
- `worker-gpu.yaml` was checked as a rendered configuration only.
- The source-specific API firewall rule was added on the public host and health passed, but a pre-existing broader rule for port 7880 matched the observed connection first. Effectiveness with that broader rule absent remains unverified.
- The address that the server sees for a request of the entry was not observed on a Linux host. `JUNTO_TRUSTED_PROXIES` names the address of the host in the container network. The setting also takes a network; the forms name one address, because the recorder and Redis are containers of the same network.
- Upgrade and `deploy/database-user.sh` have been run in the local form only (`deploy/tests/upgrade.sh`), with recordings represented by test rows and files. Public one-host backup and restore remain unverified.
- The scripts `backup.sh` and `upgrade-undo.sh` of an earlier release were run on a deployment with the role `junto_server` in the local form only (`JUNTO_UPGRADE_FROM=v0.4.0 deploy/tests/upgrade.sh`), and `restore.sh` of an earlier release was not run after an upgrade.
- In the local form, `rtc.stun_servers` stopped the recorder's requests to public STUN servers of third parties. The one-host form names its TURN port in the same setting; it was not observed there (ADR 0007).

### Invite download page

Set `JUNTO_CLIENT_DOWNLOAD_URL` in the server environment to the HTTPS page from which your team obtains the desktop client. Browser invite links point to `/join?code=…` on the server and offer that download page, the code and Open Junto. Without this setting the page links to the [public repository releases](https://github.com/luifon/junto/releases). The page does not redeem an invite; the person confirms joining inside Junto. Keep invite links private.
