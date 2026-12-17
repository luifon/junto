#!/bin/sh
# Called by linux-container.sh with the build lock held.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
# One prefix names the image and the volumes of the runner. An instance, when set, is added to the
# names of the containers and the network, so that commands of one prefix run at the same time,
# each with its own database and media server, on the same image and volumes (ADR 0905).
prefix=${JUNTO_LINUX_PREFIX:-junto-linux}
instance=${JUNTO_LINUX_INSTANCE:-}
case "$instance" in *[!a-z0-9-]*) echo "JUNTO_LINUX_INSTANCE has a character other than a-z, 0-9 and -: $instance" >&2; exit 2 ;; esac
names=$prefix${instance:+-$instance}
image=$prefix-build:1
network=$names-tests
build=$names-build
postgres=$names-postgres
postgres_image=${JUNTO_TEST_POSTGRES_IMAGE:-postgres:17-alpine}
livekit=$names-livekit
# The settings of every form of the deployment that do not depend on the host (ADR 0904).
livekit_common=$(cat "$root/deploy/livekit-common.yaml")
livekit_image=${JUNTO_TEST_LIVEKIT_IMAGE:-livekit/livekit-server:v1.13.9@sha256:d0c04791bf63ca8dcea123571827d56ba9504bd57c8d5de60ee03b5408cc3154}
proxy=$names-control
cargo_volume=$prefix-cargo
target_volume=$prefix-target
socket=${JUNTO_DOCKER_SOCKET:-/var/run/docker.sock}
build_uid=1000
build_gid=1000
own_checkout=false
wanted=${JUNTO_LINUX_CPUS:-4}
memory=${JUNTO_LINUX_MEMORY:-6g}
case "$wanted" in ''|*[!0-9]*|0) echo "JUNTO_LINUX_CPUS is not a count: $wanted" >&2; exit 2 ;; esac
processors=$(docker info --format '{{.NCPU}}' 2>/dev/null || true)
case "$processors" in ''|*[!0-9]*|0) processors=$wanted ;; esac
# JUNTO_LINUX_CPU_SET and JUNTO_LINUX_SERVICE_CPU_SET give both sets as lists, such as 0-7,8-11;
# the CI runner selects them from the free worker locks (tools/ci/budget.py).
if [ -n "${JUNTO_LINUX_CPU_SET:-}" ]; then
    cpu_budget=$(python3 "$root/tools/linux/cpu_sets.py" --sets "$processors" "$JUNTO_LINUX_CPU_SET" \
        "${JUNTO_LINUX_SERVICE_CPU_SET:-$JUNTO_LINUX_CPU_SET}")
else
    first=${JUNTO_LINUX_CPU_FIRST:-0}
    service_first=${JUNTO_LINUX_SERVICE_CPU_FIRST:-$first}
    cpu_budget=$(python3 "$root/tools/linux/cpu_sets.py" "$processors" "$wanted" "$first" "$service_first")
fi
processors=${cpu_budget%% *}
cpu_sets=${cpu_budget#* }
build_set=${cpu_sets%% *}
service_set=${cpu_sets#* }
# JUNTO_LINUX_CARGO_JOBS sets the Cargo jobs of a command that runs programs that an earlier
# command built (tools/ci/lanes.py); the memory rule of build_jobs.py is for commands that build.
if [ -n "${JUNTO_LINUX_CARGO_JOBS:-}" ]; then
    case "$JUNTO_LINUX_CARGO_JOBS" in *[!0-9]*|0) echo "JUNTO_LINUX_CARGO_JOBS is not a count: $JUNTO_LINUX_CARGO_JOBS" >&2; exit 2 ;; esac
    jobs=$JUNTO_LINUX_CARGO_JOBS
else
    jobs=$(python3 "$root/tools/linux/build_jobs.py" "$processors" "$memory")
fi
# JUNTO_LINUX_SERVICES=none starts no PostgreSQL, LiveKit and control container, for a command
# that needs none of them.
services=${JUNTO_LINUX_SERVICES:-all}
case "$services" in all|none) ;; *) echo "JUNTO_LINUX_SERVICES is all or none: $services" >&2; exit 2 ;; esac
# Outside CI, the volumes of the prefix are kept within limits (tools/linux/volumes.py); CI sets
# JUNTO_LINUX_VOLUME_CHECK=none, because tools/ci/caches.py or a new hosted machine keeps its volumes.
volume_check=${JUNTO_LINUX_VOLUME_CHECK:-all}
case "$volume_check" in all|none) ;; *) echo "JUNTO_LINUX_VOLUME_CHECK is all or none: $volume_check" >&2; exit 2 ;; esac
target_limit=${JUNTO_LINUX_TARGET_LIMIT_GIB:-60}
cargo_limit=${JUNTO_LINUX_CARGO_LIMIT_GIB:-8}
free_level=${JUNTO_LINUX_FREE_GIB:-20}
unused_days=${JUNTO_LINUX_UNUSED_DAYS:-7}
for setting in "JUNTO_LINUX_TARGET_LIMIT_GIB=$target_limit" "JUNTO_LINUX_CARGO_LIMIT_GIB=$cargo_limit" \
    "JUNTO_LINUX_FREE_GIB=$free_level" "JUNTO_LINUX_UNUSED_DAYS=$unused_days"; do
    case "${setting#*=}" in ''|*[!0-9]*) echo "${setting%%=*} is not a whole number: ${setting#*=}" >&2; exit 2 ;; esac
done
for setting in "JUNTO_LINUX_TARGET_LIMIT_GIB=$target_limit" "JUNTO_LINUX_CARGO_LIMIT_GIB=$cargo_limit"; do
    case "${setting#*=}" in *[!0]*) ;; *) echo "${setting%%=*} is not a whole number above 0: ${setting#*=}" >&2; exit 2 ;; esac
done
printf 'Build budget: CPUs %s, services %s, %s memory, %s Cargo jobs\n' "$build_set" "$service_set" "$memory" "$jobs"
if [ "$(uname -s)" = Linux ]; then
    if [ "$(id -u)" -eq 0 ]; then
        own_checkout=true
    else
        build_uid=$(id -u)
        build_gid=$(id -g)
    fi
fi
holder=$names-volumes
# Every container that the run can create.
created=$build
[ "$services" = none ] || created="$created $proxy $livekit $postgres"
[ "$volume_check" = none ] || created="$created $holder $holder-check $holder-read"
remove_all() {
    for name in $created; do docker rm -f -v "$name" >/dev/null 2>&1 || true; done
    docker network rm "$network" >/dev/null 2>&1 || true
}
client="" watcher="" volumes="" signalled=false
running() {
    for process in "$@"; do
        if kill -0 "$process" 2>/dev/null; then return 0; fi
    done
    return 1
}
cleanup() {
    # A second signal, such as a second Ctrl-C or the TERM of the watcher, must not end the
    # cleanup in its middle.
    trap '' INT TERM HUP
    [ -z "$watcher" ] || kill "$watcher" 2>/dev/null || true
    # volumes.py notes the TERM, removes a container that its open request still creates, and ends.
    [ -z "$volumes" ] || kill "$volumes" 2>/dev/null || true
    remove_all
    # After a signal a request to Docker that was open can still create its container, also when
    # the signal ended its client: the removal is repeated until volumes.py and the client of the
    # build have ended, and once more a second after that.
    if "$signalled"; then
        # shellcheck disable=SC2086
        while running $volumes $client; do
            sleep 1
            remove_all
        done
        sleep 1
        remove_all
    fi
}
# Existing names indicate another run or interrupted cleanup; never replace them.
for name in "$build" "$postgres" "$livekit" "$proxy" "$holder" "$holder-check" "$holder-read"; do
    if docker container inspect "$name" >/dev/null 2>&1; then
        echo "container $name already exists" >&2
        exit 1
    fi
done
if docker network inspect "$network" >/dev/null 2>&1; then
    echo "network $network already exists; inspect and remove the interrupted run before retrying" >&2
    exit 1
fi
# The image is built only when the key of its inputs (the files of tools/linux and the build
# arguments) differs from the label of the existing image. The classic builder enforces the same
# processor and memory bounds as the command container; BuildKit ignores these docker build
# flags. Its cache is the chain of intermediate images of this prefix.
inputs=$(python3 "$root/tools/linux/image_inputs.py" "$root/tools/linux" "BUILD_UID=$build_uid" \
    "BUILD_GID=$build_gid" "JUNTO_LINUX_IMAGE=$prefix")
existing=$(docker image inspect --format '{{index .Config.Labels "junto-linux-inputs"}}' "$image" 2>/dev/null || true)
if [ "$existing" = "$inputs" ]; then
    printf 'Image %s has the inputs %s; not built\n' "$image" "$inputs"
elif [ "${JUNTO_LINUX_IMAGE_BUILT:-}" = 1 ]; then
    echo "image $image does not have the inputs $inputs of this checkout, and JUNTO_LINUX_IMAGE_BUILT=1 forbids a build" >&2
    exit 1
else
    DOCKER_BUILDKIT=0 docker build --force-rm --label "junto-linux-inputs=$inputs" \
        --cpuset-cpus "$build_set" --memory "$memory" --memory-swap "$memory" \
        --build-arg "BUILD_UID=$build_uid" --build-arg "BUILD_GID=$build_gid" \
        --build-arg "JUNTO_LINUX_IMAGE=$prefix" -t "$image" \
        -f "$root/tools/linux/Dockerfile" "$root/tools/linux"
    # The images of this prefix that are not the new image or one of its parents are replaced
    # chains. Each is removed by its identifier with --no-prune: with the containerd image store,
    # the removal of an image with its parents also removes a parent that another image still
    # has as its parent. `docker image prune` is not used: the daemon runs one prune at a time.
    # An image that a container still uses stays.
    current=$(docker image inspect --format '{{.Id}}' "$image")
    kept=""
    while [ -n "$current" ]; do
        kept="$kept $current"
        current=$(docker image inspect --format '{{.Parent}}' "$current" 2>/dev/null || true)
    done
    replaced=""
    for candidate in $(docker image ls -a -q --no-trunc --filter "label=junto-linux-image=$prefix"); do
        case " $kept " in *" $candidate "*) ;; *) replaced="$replaced $candidate" ;; esac
    done
    if [ -n "$replaced" ]; then
        # shellcheck disable=SC2086
        docker image rm --no-prune $replaced >/dev/null || echo "some replaced images of $prefix are still in use" >&2
    fi
fi
# The label names the prefix whose runs keep the volume within its limits; the volumes of CI have none.
if [ "$volume_check" = all ]; then
    docker volume create --label "junto-linux-volume=$prefix" "$cargo_volume" >/dev/null
    docker volume create --label "junto-linux-volume=$prefix" "$target_volume" >/dev/null
else
    docker volume create "$cargo_volume" >/dev/null
    docker volume create "$target_volume" >/dev/null
fi
# The creation of the network claims the names of the run: a run whose network Docker refuses,
# because another run took the names, removes nothing. The creation runs in a process group of its
# own, so that a signal to the group of the caller does not cut it short; a signal to this script
# takes effect when it has ended.
trap 'signalled=true' INT TERM HUP
python3 -c 'import os, sys; os.setpgid(0, 0); os.execvp("docker", sys.argv[1:])' docker network create "$network" >/dev/null
trap cleanup EXIT
trap 'signalled=true; exit 130' INT TERM HUP
if "$signalled"; then exit 130; fi
# The caller usually starts the lock program (tools/serial.sh), whose child this script is; when
# the caller ends that program, or when this script is killed, the watcher ends the run: it sends
# TERM to this script while the script runs, and removes the containers and the network itself
# when it does not, and again 5 seconds later for a request that was open. It runs before the
# first container is created and knows all their names. volumes.py creates no container once this
# script has ended (JUNTO_LINUX_RUNNER_PID).
# The lock is held through the inherited descriptor until the last of these processes ends.
parent=$PPID
self=$$
(
    trap - EXIT TERM
    # A HUP or INT to the whole group, as at the end of an SSH session, leaves the watcher.
    trap '' HUP INT
    while kill -0 "$self" 2>/dev/null && [ "$(ps -o ppid= -p "$self" | tr -d ' ')" = "$parent" ]; do
        sleep 1
    done
    if kill -0 "$self" 2>/dev/null; then
        kill -TERM "$self"
    else
        remove_all
        sleep 5
        remove_all
    fi
) &
watcher=$!
export JUNTO_LINUX_RUNNER_PID="$self"
# The checks run in the background, so that a signal runs the cleanup at once, which also removes
# their containers. The build starts only when the check before it ends with status 0; at status 3
# the check has given its reason.
if [ "$volume_check" = all ]; then
    python3 "$root/tools/linux/volumes.py" before "$prefix" "$names" "$image" "$build_set" \
        "$target_limit" "$cargo_limit" "$free_level" "$unused_days" &
    volumes=$!
    volume_status=0
    wait "$volumes" || volume_status=$?
    volumes=""
    case "$volume_status" in
        0) ;;
        3) exit 1 ;;
        *) echo "The build does not start: the check of the volumes ended with status $volume_status" >&2; exit 1 ;;
    esac
fi
if [ "$services" = all ]; then
docker run -d --name "$postgres" --network "$network" --network-alias postgres \
    --cpuset-cpus "$service_set" --cpus "${JUNTO_LINUX_POSTGRES_CPUS:-0.75}" --memory 1536m --memory-swap 1536m \
    -e POSTGRES_HOST_AUTH_METHOD=trust \
    "$postgres_image" \
    -c max_connections=400 -c fsync=off -c shared_preload_libraries=pg_stat_statements \
    -c pg_stat_statements.max=100000 >/dev/null
docker run -d --name "$livekit" --network "$network" --network-alias livekit \
    --cpuset-cpus "$service_set" --cpus 1 --memory 768m --memory-swap 768m \
    -e "LIVEKIT_CONFIG=port: 7880
keys:
  devkey: secret
rtc:
  tcp_port: 7881
  udp_port: 7882
  use_external_ip: false
webhook:
  api_key: devkey
  urls:
    - http://$build:17890/internal/media/notifications
$livekit_common
" "$livekit_image" \
    --dev --bind 0.0.0.0 >/dev/null
docker run -d --user 0 --name "$proxy" --network "$network" --network-alias control \
    --cpuset-cpus "$service_set" --cpus 0.25 --memory 128m --memory-swap 128m \
    --mount "type=bind,src=$socket,dst=/var/run/docker.sock" \
    -e JUNTO_TEST_LIVEKIT_CONTAINER="$livekit" \
    "$image" python3 /opt/junto-linux/docker-control.py >/dev/null
fi
# Docker creates a missing mount point as its own user, which is root on a Linux host.
mkdir -p "$root/spikes/test-participant/target"
# The build gets at most JUNTO_LINUX_CPUS processors (default 4) as a set and not as a
# quota, and JUNTO_LINUX_MEMORY of memory (default 6g). A quota stops every thread of the
# container for the rest of each 100 ms in which it is used up, and a test that measures
# sound in real time then measures those stops. Cargo jobs also fit the memory budget:
# 2 GiB for the session and other work, and 3 GiB per compiler or linker job (ADR 0905).
# The other three containers have quotas:
# PostgreSQL defaults to 0.75 processor (JUNTO_LINUX_POSTGRES_CPUS replaces it), LiveKit gets
# 1 and control 0.25; together they have 2.4 GiB of memory. No container may use swap.
# Test service ports are not published; no host display, sound or home is mounted.
if "$own_checkout"; then
    set -- /src /target /usr/local/cargo/registry -- /opt/junto-linux/session.sh "$@"
else
    set -- /target /usr/local/cargo/registry -- /opt/junto-linux/session.sh "$@"
fi
status=0
run_build() {
    if [ "${JUNTO_LINUX_CAMERA:-}" = 1 ]; then
        python3 "$root/tools/linux/camera.py" "$@"
    else
        "$@"
    fi
}
# The client runs in the background, so that a signal to this script runs its cleanup at once:
# the shell runs a trap only after a command in the foreground has ended.
run_build docker run --name "$build" --user 0 --network "$network" --memory "$memory" --memory-swap "$memory" --cpuset-cpus "$build_set" --shm-size 512m \
    --mount "type=bind,src=$root,dst=/src" \
    --mount "type=volume,src=$cargo_volume,dst=/usr/local/cargo/registry" \
    --mount "type=volume,src=$target_volume,dst=/target" \
    --mount "type=volume,src=$target_volume,dst=/src/spikes/test-participant/target" \
    -e "CARGO_BUILD_JOBS=$jobs" -e CARGO_TARGET_DIR=/target -e CARGO_INCREMENTAL -e CARGO_TERM_COLOR \
    -e JUNTO_UPDATE_SOURCE -e SOURCE_DATE_EPOCH -e JUNTO_CI_TOOLS \
    -e JUNTO_TEST_DATABASE_URL=postgres://postgres@postgres/postgres \
    -e JUNTO_TEST_LIVEKIT_API_URL=http://livekit:7880 \
    -e JUNTO_TEST_LIVEKIT_URL=ws://livekit:7880 \
    -e JUNTO_TEST_LIVEKIT_API_KEY=devkey -e JUNTO_TEST_LIVEKIT_API_SECRET=secret \
    -e JUNTO_TEST_LIVEKIT_CONTAINER="$livekit" \
    -e JUNTO_TEST_WEBHOOK_ADDRESS=0.0.0.0:17890 \
    -e JUNTO_TEST_VIRTUAL_AUDIO=1 -e TZ=UTC -e "JUNTO_LINUX_SERVICES=$services" \
    "$image" /opt/junto-linux/run-as-user.sh "$build_uid" "$build_gid" "$@" &
client=$!
wait "$client" || status=$?
client=""
if [ "$status" -ne 0 ]; then
    docker logs "$postgres" 2>&1 | grep -E \
        'PANIC|FATAL|No space left|server process.*terminated|database system.*interrupted|recovery in progress' \
        >&2 || true
fi
if [ -n "${JUNTO_LINUX_ARTIFACTS:-}" ]; then
    mkdir -p "$JUNTO_LINUX_ARTIFACTS"
    if ! docker cp "$build:/tmp/junto-linux-artifacts/." "$JUNTO_LINUX_ARTIFACTS/"; then
        echo "could not copy Linux artifacts" >&2
        if [ "$status" -eq 0 ]; then status=1; fi
    fi
fi
# With the volume check, a signal from here on does not change the status of the command.
[ "$volume_check" = none ] || trap 'signalled=true; exit "$status"' INT TERM HUP
# The check after the command sees a build container that is still there as a user of the volumes.
docker rm -f -v "$build" >/dev/null 2>&1 || echo "warning: the container $build was not removed" >&2
if [ "$volume_check" = all ]; then
    python3 "$root/tools/linux/volumes.py" after "$prefix" "$names" "$image" "$build_set" \
        "$target_limit" "$cargo_limit" &
    volumes=$!
    volume_status=0
    wait "$volumes" || volume_status=$?
    volumes=""
    [ "$volume_status" -eq 0 ] || echo "warning: the check of the volumes after the command ended with status $volume_status" >&2
fi
exit "$status"
