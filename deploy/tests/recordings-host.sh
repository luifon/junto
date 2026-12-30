#!/bin/sh
# Starts the two files of the form with a recordings host (ADR 0617) on one machine, as two
# Compose projects with separate networks, and checks that the main host never needs the
# other one:
# - the server starts before the recordings host exists, and reaches the files when it comes;
# - a link that is cut without a word makes the files absent, and the server goes on
#   answering at once;
# - the server restarts while the files are absent, and writes nothing in their place;
# - the files are back without a restart, also after the containers of the other host were
#   created again, and the server and the worker have their rights on them.
# The media server uses the network of the host, so the ports 3478, 5349, 7880, 7881 and
# 7882 must be free. The entry is not started. Everything is removed at the end.
#
# With the test participant (JUNTO_TEST_PARTICIPANT, the program of
# spikes/test-participant), the recorder and the worker start too, and
# recordings_host_driver.py records calls while the other host goes away and returns. That
# part needs six processors and 13 GiB of free disk space, as deploy/tests/recording.sh.
# It runs on Linux only: Docker on another system shares no mount with its host.
#
#   deploy/tests/recordings-host.sh [<name prefix of the two projects>]
#
# JUNTO_RECORDINGS_HOST_TEST_KEEP=1  leaves both projects running at the end, for a look or a
#                                    measurement, and prints the directory of their settings.
set -eu
if [ "$(uname -s)" != Linux ]; then
    echo "not run: the file share needs a mount that the host and its containers share, which Docker has only on Linux"
    exit 0
fi
prefix=${1:-junto-recordings-host}
deploy=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/$prefix.XXXXXX")
cd "$deploy"

participant=${JUNTO_TEST_PARTICIPANT:-}
port=${JUNTO_LOCAL_PORT:-18080}

main() {
    docker compose -p "$prefix-main" --env-file "$work/main.env" -f main-host.yaml \
        -f tests/recordings-host-main.yaml "$@"
}
other() {
    docker compose -p "$prefix-other" --env-file "$work/other.env" -f recordings-host.yaml \
        -f tests/recordings-host-other.yaml "$@"
}
# The mount outlives its container. A container ends it, so that the test needs no right on
# the host.
unmount() {
    docker run --rm --network none --memory 64m --cpus 1 --pids-limit 32 --cap-drop ALL --cap-add SYS_ADMIN \
        --security-opt apparmor=unconfined --entrypoint umount \
        --mount "type=bind,src=$work/mount,dst=/share,bind-propagation=rshared" \
        "$prefix-main-share" -l /share/files
}
remove() {
    code=$?
    if [ "${JUNTO_RECORDINGS_HOST_TEST_KEEP:-}" = 1 ]; then
        echo "the projects $prefix-main and $prefix-other still run, with the settings and the mount in $work"
        exit "$code"
    fi
    if [ "$code" -ne 0 ]; then
        main ps -a || true
        other ps -a || true
        main logs --tail 25 || true
        other logs --tail 25 || true
    fi
    main stop share > /dev/null 2>&1 || true
    unmount > /dev/null 2>&1 || true
    other down -v --timeout 20 > /dev/null 2>&1 || true
    main down -v --timeout 20 > /dev/null 2>&1 || true
    if grep -q " $work/mount/" /proc/mounts; then
        echo "the file system at $work/mount/files is still mounted; end it with umount" >&2
    else
        rm -rf "$work"
    fi
    exit "$code"
}
trap remove EXIT
trap 'exit 130' INT TERM

mkdir "$work/models" "$work/mount"
(
    umask 077
    ./generate-secrets.sh > "$work/secrets"
    {
        cat "$work/secrets"
        echo "JUNTO_SERVER_HOST=chat.example.test"
        echo "JUNTO_LIVEKIT_HOST=livekit.example.test"
        echo "JUNTO_TURN_HOST=turn.example.test"
        echo "JUNTO_ACME_EMAIL=admin@example.test"
        echo "JUNTO_ENTRY_CERTIFICATES=local_certs"
        echo "JUNTO_LOCAL_PORT=$port"
        echo "JUNTO_PUBLIC_IP=172.31.245.1"
        echo "JUNTO_BACKEND_SUBNET=172.31.245.0/24"
        echo "JUNTO_BACKEND_GATEWAY=172.31.245.1"
        echo "JUNTO_BACKEND_SERVER=172.31.245.10"
        echo "JUNTO_BACKEND_REDIS=172.31.245.11"
        echo "JUNTO_BACKEND_LINK=172.31.245.12"
        echo "JUNTO_RECORDINGS_MOUNT=$work/mount"
        echo "JUNTO_SHARE_SUBNET=172.31.248.0/24"
        echo "JUNTO_SHARE_GATEWAY=172.31.248.1"
        echo "JUNTO_SHARE_LINK=172.31.248.12"
        echo "JUNTO_POSTGRES_MEMORY=512m"
        echo "JUNTO_SERVER_MEMORY=512m"
        echo "JUNTO_LIVEKIT_MEMORY=512m"
    } > "$work/main.env"
    {
        grep -v JUNTO_POSTGRES_PASSWORD "$work/secrets"
        echo "JUNTO_LIVEKIT_HOST=livekit.example.test"
        echo "JUNTO_MODELS_DIR=$work/models"
        # The main host is reached at the address of the machine in its own network.
        echo "JUNTO_PUBLIC_IP=172.31.245.1"
        echo "JUNTO_TEST_SIGNALLING=172.31.245.1"
        echo "JUNTO_BACKEND_SUBNET=172.31.246.0/24"
        echo "JUNTO_BACKEND_GATEWAY=172.31.246.1"
        echo "JUNTO_BACKEND_LINK=172.31.246.12"
        echo "JUNTO_SHARE_SUBNET=172.31.247.0/24"
        echo "JUNTO_SHARE_GATEWAY=172.31.247.1"
        echo "JUNTO_SHARE_SERVER=172.31.247.10"
        echo "JUNTO_SHARE_LINK=172.31.247.12"
    } > "$work/other.env"
)
main build server init share link
other build init share link
main_key=$(main run --rm --no-deps -T link genkey)
other_key=$(other run --rm --no-deps -T link genkey)
(
    umask 077
    echo "JUNTO_LINK_DATA_PUBLIC_KEY=$other_key" >> "$work/main.env"
    echo "JUNTO_LINK_PUBLIC_PUBLIC_KEY=$main_key" >> "$work/other.env"
)

# The answer of the health route, which the server must give within 2 seconds.
health() {
    main exec -T server bash -c 'exec 3<>/dev/tcp/127.0.0.1/8080 \
        && printf "GET /api/v1/health HTTP/1.0\r\nHost: localhost\r\n\r\n" >&3 \
        && timeout 2 cat <&3' 2>/dev/null || true
}
# Waits until the server states that the recordings are reached or not.
#   states <true or false> <seconds> <what it shows>
states() {
    since=$(date +%s)
    while :; do
        answer=$(health)
        case "$answer" in
            *"\"recordings_reachable\":$1"*)
                echo "ok    $3 (after $(($(date +%s) - since)) s)"
                return ;;
            *'"recordings_reachable"'*) ;;
            *) [ "$4" = starting ] || { echo "FAIL  the server did not answer within 2 seconds: $3"; exit 1; } ;;
        esac
        if [ "$(($(date +%s) - since))" -ge "$2" ]; then
            echo "FAIL  not within $2 s: $3. The health route: $answer"
            exit 1
        fi
        sleep 1
    done
}
in_server() {
    main exec -T server bash -c "$1"
}
place=/var/lib/junto/recordings-host/files

main up -d server livekit link share
main up -d --wait --wait-timeout 300 server
states false 60 "the server serves before the recordings host exists" starting
if in_server "touch $place/recordings-in-the-wrong-place 2>/dev/null"; then
    echo "FAIL  the server can write into the directory below the mount"
    exit 1
fi
echo "ok    the server cannot write into the directory below the mount"

other up -d --wait --wait-timeout 120 link share
states true 60 "the files are reached when their host comes, without a restart" running

in_server "cd $place && mkdir recordings/one && echo first > recordings/one/file && chgrp -R 10001 recordings/one \
    && ln recordings/one/file recordings/one/second && mv recordings/one/second recordings/one/third \
    && echo request > spool/.pending && chgrp 10002 spool/.pending && mv spool/.pending spool/a.request" \
    || { echo "FAIL  the server cannot write the files of the other host"; exit 1; }
# Runs a command on the files of the recordings host as another user of that host.
beside() {
    user=$1
    shift
    docker run --rm --network none --memory 64m --cpus 1 --pids-limit 32 --cap-drop ALL --user "$user" \
        --entrypoint bash -v "$prefix-other_files:/files" "$prefix-other-share" -c "$1"
}
beside 10001:10001 'cat /files/recordings/one/third && ! ls /files/spool 2>/dev/null' > "$work/worker" \
    || { echo "FAIL  the rights of the user of a job are other than on one host"; exit 1; }
beside 0:10002 'cat /files/spool/a.request' >> "$work/worker" \
    || { echo "FAIL  the group of the spool cannot read a request"; exit 1; }
[ "$(tr '\n' ' ' < "$work/worker")" = "first request " ]
echo "ok    the server, a job and the loop of the worker have the rights that they have on one host"

# The recorder and the worker write on their own host. The server looks for a name before it
# exists, and must see the file, its place in the directory and its growth at once.
on_other() {
    docker exec "$(other ps -q share)" bash -c "cd /files/recordings/one && $1"
}
for name in late1 late2 late3; do
    before=$(in_server "cd $place/recordings/one && ls | grep -c -x $name; cat $name 2> /dev/null" || true)
    on_other "echo part > $name"
    made=$(in_server "cd $place/recordings/one && ls | grep -c -x $name; cat $name" || true)
    on_other "echo end >> $name"
    grown=$(in_server "cat $place/recordings/one/$name" || true)
    on_other "rm $name"
    gone=$(in_server "cd $place/recordings/one && ls | grep -c -x $name" || true)
    if [ "$before/$made/$grown/$gone" != "$(printf '0/1\npart/part\nend/0')" ]; then
        echo "FAIL  the server sees a file that its host wrote too late: $before/$made/$grown/$gone"
        exit 1
    fi
done
echo "ok    the server sees a file that the other host writes, its growth and its deletion at once"

# The link loses its path without an end of any connection.
link=$(other ps -q link)
docker network disconnect "$prefix-other_backend" "$link"
states false 45 "a silent cut of the link makes the files absent, and the server answers" running
main restart server > /dev/null
main up -d --wait --wait-timeout 120 server
states false 30 "the server restarts while the files are absent" starting
docker network connect --alias link --ip 172.31.246.12 "$prefix-other_backend" "$link"
states true 90 "the files are back after the link is, without a restart" running
[ "$(in_server "cat $place/recordings/one/third")" = first ]
echo "ok    the files are the ones from before the cut"

other down --timeout 20 > /dev/null 2>&1
states false 45 "the files are absent while their host is off" running
other up -d --wait --wait-timeout 120 link share
states true 90 "the files are back after the containers of their host were created again" running
[ "$(in_server "cat $place/recordings/one/third")" = first ]
echo "ok    the files are the ones from before"

mounts=$(grep -c " $work/mount/files " /proc/mounts || true)
if [ "$mounts" != 1 ]; then
    echo "FAIL  the files are mounted $mounts times after the absences"
    exit 1
fi
echo "ok    the files are mounted once after the absences"

if [ -n "$participant" ]; then
    # The request of the check above is none that a worker can run.
    in_server "rm $place/spool/a.request"
    # The media server answers a request over UDP from the address of the network that the
    # request came from. Here both hosts are one machine, so the media address is the one
    # that the recorder's network has.
    sed -i "s/^JUNTO_PUBLIC_IP=.*/JUNTO_PUBLIC_IP=172.31.246.1/" "$work/main.env"
    main up -d --wait --wait-timeout 180 livekit server
    other up -d --build --wait --wait-timeout 600
    python3 -B "$deploy/tests/recordings_host_driver.py" --project "$prefix-main" --env-file "$work/main.env" \
        --compose-file main-host.yaml --compose-file tests/recordings-host-main.yaml \
        --origin "http://127.0.0.1:$port" --participant "$participant" \
        --link "$(other ps -q link)" --network "$prefix-other_backend" --address 172.31.246.12
fi
echo "all checks passed"
