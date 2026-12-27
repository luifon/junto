#!/bin/sh
# Tests deploy/backup.sh and deploy/restore.sh with the local form (ADR 0902, "a restore
# from a backup"; ADR 0911):
# - a backup of a server that runs, while messages with attachments are written, with a
#   channel and a recording that are deleted between the copy of the database and the list
#   of the files;
# - restores that are refused, among them a backup of another schema, and one that fails
#   before anything is replaced;
# - a restore into a new, empty deployment with other secrets, which is ended by force while
#   it unpacks the archive and again after the files were replaced, and its third run; the
#   log of PostgreSQL, with every statement logged, holds no secret;
# - in the restored deployment: every message, attachment and recording directory that the
#   database names, nothing of what was deleted before the backup, the role of the server as
#   the owner, and the list of the directories that the database does not name;
# - a restore that gets the stop signal while it lists those directories;
# - a restore whose listing fails;
# - a backup that expired, a backup that gets SIGINT in its process group while the server
#   removes the directories without a row, and a backup that removes what is left and states
#   the directories that are lost;
# - a backup and a restore with without-recorder.yaml.
# Only the database and the server are started. Everything is removed at the end. The test
# waits three times for the deletion of files by the server and takes about 10 minutes.
#
#   deploy/tests/backup-restore.sh [<project name>]
set -eu
project=${1:-junto-backup-test}
server_image="$project-server"
init_image="$project-init"
deploy=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/$project.XXXXXX")
port=${JUNTO_LOCAL_PORT:-8080}
cd "$deploy"

mkdir "$work/models" "$work/bin"
settings() {
    (
        umask 077
        {
            ./generate-secrets.sh
            echo "JUNTO_MODELS_DIR=$work/models"
            echo "JUNTO_LOCAL_PORT=$port"
            echo "JUNTO_POSTGRES_MEMORY=512m"
            echo "JUNTO_SERVER_MEMORY=512m"
            echo "JUNTO_SERVER_IMAGE=$server_image"
            echo "JUNTO_INIT_IMAGE=$init_image"
        } > "$1"
    )
}
settings "$work/env"
export JUNTO_ENV_FILE="$work/env" COMPOSE_PROJECT_NAME="$project"
compose() {
    docker compose --env-file "$work/env" -f local.yaml "$@"
}
driver() {
    step=$1
    shift
    python3 -B "$deploy/tests/content_driver.py" "$step" --project "$project" --env-file "$work/env" \
        --compose-file local.yaml --origin "http://127.0.0.1:$port" --state "$work/state.json" \
        --stop-file "$work/stop" "$@"
}
writer=""
remove() {
    code=$?
    [ -z "$writer" ] || kill "$writer" 2>/dev/null || true
    if [ "$code" -ne 0 ]; then
        compose ps -a || true
        compose logs --tail 30 server postgres || true
    fi
    # A failure after the restore that was ended while it unpacked leaves its container, and
    # the program that holds the input of that container, running.
    [ ! -f "$work/unpacking" ] || kill "$(cat "$work/unpacking")" 2>/dev/null || true
    left=$(docker ps -aq --filter "label=com.docker.compose.project=$project" --filter "label=junto.script=restore")
    # shellcheck disable=SC2086
    [ -z "$left" ] || docker rm -f $left > /dev/null 2>&1 || true
    compose down -v --timeout 20 > /dev/null 2>&1 || true
    docker image rm "$server_image" "$init_image" > /dev/null 2>&1 || true
    rm -rf "$work"
    exit "$code"
}
trap remove EXIT
trap 'exit 130' INT TERM

failures=0
check() {
    if [ "$2" = "$3" ]; then
        echo "ok    $1"
    else
        echo "FAIL  $1: got \"$2\", expected \"$3\""
        failures=$((failures + 1))
    fi
}
server_id() {
    curl -fsS --max-time 10 "http://127.0.0.1:$port/api/server" | sed -n 's/.*"server_id":"\([^"]*\)".*/\1/p'
}
sql() {
    compose exec -T postgres psql -U junto -d postgres -At -c "$1" < /dev/null
}
# A step of the driver that ends with a failure is one failed check of this script. The
# driver prints "FAIL" for a check of its own, and a Python error for a request that the
# server refused.
driver_check() {
    if ! driver "$@"; then
        echo "FAIL  the step \"$1\" of the content driver ended with a failure, which it printed before this line"
        failures=$((failures + 1))
    fi
}
# The server refuses a new file while the free space of its volumes is at its reserve of
# 5 GiB or below (ADR 0605). This test writes attachments, so with that little space it ends
# here and states the space, and not later with an upload that the server refused.
storage() {
    if curl -fsS --max-time 10 "http://127.0.0.1:$port/api/v1/health" | grep -q '"storage_low":true'; then
        echo "FAIL  $1: the server states storage_low. The disk of its volumes has 5 GiB or less of free space, and the server refuses new files (ADR 0605). The free space of that disk:"
        compose exec -T server df -h /var/lib/junto/attachments < /dev/null || true
        exit 1
    fi
}
checksums() {
    (cd "$1" && shift && { sha256sum "$@" 2>/dev/null || shasum -a 256 "$@"; } > SHA256SUMS)
}
# The values of the secrets of a settings file that a log holds.
secrets_in() {
    found=0
    for value in $(sed -n -E 's/^JUNTO_[A-Z_]*(PASSWORD|SECRET|API_KEY)=//p' "$1"); do
        if grep -q -F "$value" "$2"; then
            found=$((found + 1))
        fi
    done
    echo "$found"
}
# A program named "docker" in front of the real one, for the script under test. It runs a
# step of the test before or after the one call whose arguments hold a text (ADR 0911). A
# new file takes the place of the program, because a shell reads its script while it runs,
# and a program of an earlier step can still run.
real=$(command -v docker)
in_front() {
    cat > "$work/bin/docker.next" <<EOF
#!/bin/sh
case "\$*" in
    *"$1"*)
$2
        ;;
esac
exec "$real" "\$@"
EOF
    chmod +x "$work/bin/docker.next"
    mv "$work/bin/docker.next" "$work/bin/docker"
}
# Runs deploy/restore.sh or deploy/backup.sh with the program in front of docker, and stores
# the process identifier of the script, so that a step of the program can end the script.
# Prints the exit code.
in_background() {
    log=$1
    shift
    PATH="$work/bin:$PATH" "$@" > "$log" 2>&1 &
    echo "$!" > "$work/script"
    code=0
    wait "$!" || code=$?
    echo "$code"
}
# Runs a script as in_background does, in a process group of its own, as a shell with job
# control starts a command. A step of the program in front of docker can then send a signal
# to the group, as Ctrl-C in a terminal does: the script, the program and the docker client
# get it. A command that a shell without job control starts in the background ignores
# SIGINT, and a script cannot trap a signal that it ignored at its start, so SIGINT gets its
# default action again before the script starts.
in_group() {
    log=$1
    shift
    PATH="$work/bin:$PATH" python3 -B -c 'import os, signal, sys
os.setpgid(0, 0)
signal.signal(signal.SIGINT, signal.SIG_DFL)
os.execvp(sys.argv[1], sys.argv[1:])' "$@" > "$log" 2>&1 &
    pid=$!
    echo "$pid" > "$work/script"
    code=0
    wait "$pid" || code=$?
    echo "$code"
}
# The one-off containers of deploy/restore.sh in this project that run.
restore_containers() {
    docker ps -q --filter "label=com.docker.compose.project=$project" --filter "label=junto.script=restore" | wc -l | tr -d ' '
}
# The number of databases of a name.
databases() {
    sql "select count(*) from pg_database where datname = '$1'"
}

compose up -d --build --wait --wait-timeout 600 postgres server
compose pull recorder
storage "before the first message"
first_id=$(server_id)
driver prepare

# The backup. Messages are written during all of it. Before the server lists the files,
# and so after the copy of the database, the test deletes a channel and a recording and
# waits longer than the server waits before it deletes their directories.
driver write &
writer=$!
tries=0
until [ -f "$work/stop.sent" ] && [ "$(wc -l < "$work/stop.sent")" -ge 3 ]; do
    tries=$((tries + 1))
    if [ "$tries" -ge 60 ]; then
        echo "FAIL  no message was written before the backup"
        exit 1
    fi
    sleep 1
done
in_front " backup-files " "        python3 -B '$deploy/tests/content_driver.py' between --project '$project' --env-file '$work/env' --compose-file local.yaml --origin 'http://127.0.0.1:$port' --state '$work/state.json' >&2 || exit 1"
started=$(date +%s)
server_started=$(docker inspect --format '{{.State.StartedAt}}' "$(compose ps -q server)")
PATH="$work/bin:$PATH" ./backup.sh local.yaml "$work/backup" > "$work/backup.log" 2>&1 || { cat "$work/backup.log"; exit 1; }
touch "$work/stop"
written=0
wait "$writer" || written=$?
writer=""
cat "$work/backup.log"
check "the backup has its six files" "$(cd "$work/backup" && LC_ALL=C ls -A | tr '\n' ' ')" "SHA256SUMS database.dump env files.tar left-out schema "
check "the file schema states the newest migration of the database" "$(cat "$work/backup/schema")" \
    "schema $(compose exec -T postgres psql -U junto -d junto -At -c 'select max(version) from _sqlx_migrations where success' < /dev/null)"
check "the server ran during the backup and runs after it" "$(compose ps --status running --format '{{.Service}}' server)" "server"
check "the server was not stopped for the backup" "$(docker inspect --format '{{.State.StartedAt}}' "$(compose ps -q server)")" "$server_started"
check "the process that wrote messages during the backup ended without a failure" "$written" "0"
check "the backup is readable for its owner only" \
    "$(find "$work/backup" \( -perm -040 -o -perm -020 -o -perm -010 -o -perm -004 -o -perm -002 -o -perm -001 \) | wc -l | tr -d ' ')" "0"
check "the output of the backup holds no secret" "$(secrets_in "$work/env" "$work/backup.log")" "0"
check "the backup states no directory that is not on the disk" "$(grep -c 'not on the disk' "$work/backup.log" || true)" "0"
driver_check released --backup "$work/backup"

# A backup whose archive ends inside a file is refused before a container is stopped.
cp -R "$work/backup" "$work/cut-archive"
head -c 100000 "$work/backup/files.tar" > "$work/cut-archive/files.tar"
checksums "$work/cut-archive" database.dump files.tar env left-out schema
status=0
./restore.sh local.yaml "$work/cut-archive" > "$work/restore.log" 2>&1 || status=$?
check "a restore of an archive that was cut is refused" "$([ "$status" -ne 0 ] && grep -c 'is not a readable archive' "$work/restore.log")" "1"
check "that restore stopped nothing" "$(compose ps --status running --format '{{.Service}}' server)" "server"

# An archive whose members have other names than the two directories is refused.
cp -R "$work/backup" "$work/renamed"
mkdir "$work/renamed/content"
tar -xf "$work/backup/files.tar" -C "$work/renamed/content" 2>/dev/null || true
(cd "$work/renamed/content" && tar -cf ../files.tar ./attachments ./recordings)
rm -rf "$work/renamed/content"
checksums "$work/renamed" database.dump files.tar env left-out schema
status=0
./restore.sh local.yaml "$work/renamed" > "$work/restore.log" 2>&1 || status=$?
check "a restore of an archive with other member names is refused" "$([ "$status" -ne 0 ] && grep -c 'has a member outside' "$work/restore.log")" "1"

# An archive with a member that is a link is refused.
cp -R "$work/backup" "$work/linked"
mkdir -p "$work/linked/content/attachments" "$work/linked/content/recordings"
ln -s /etc "$work/linked/content/attachments/outside"
(cd "$work/linked/content" && tar -cf ../files.tar attachments recordings)
rm -rf "$work/linked/content"
checksums "$work/linked" database.dump files.tar env left-out schema
status=0
./restore.sh local.yaml "$work/linked" > "$work/restore.log" 2>&1 || status=$?
check "a restore of an archive with a link is refused" "$([ "$status" -ne 0 ] && grep -c 'that is not a file or a directory' "$work/restore.log")" "1"
check "that restore stopped nothing" "$(compose ps --status running --format '{{.Service}}' server)" "server"

# A list of checksums that does not name the archive is refused.
cp -R "$work/backup" "$work/unlisted"
checksums "$work/unlisted" database.dump env left-out schema
cp "$work/unlisted/files.tar" "$work/unlisted/filesXtar"
(cd "$work/unlisted" && { sha256sum filesXtar 2>/dev/null || shasum -a 256 filesXtar; } >> SHA256SUMS)
status=0
./restore.sh local.yaml "$work/unlisted" > "$work/restore.log" 2>&1 || status=$?
check "a restore without a checksum of the archive is refused" "$([ "$status" -ne 0 ] && grep -c 'has no checksum of files.tar' "$work/restore.log")" "1"

# An explicit image that is absent must not trigger a build or stop the running server.
before_missing=$(docker inspect --format '{{.State.StartedAt}}' "$(compose ps -q server)")
status=0
JUNTO_SERVER_IMAGE="$project-unavailable" ./restore.sh local.yaml "$work/backup" > "$work/restore.log" 2>&1 || status=$?
check "a restore with a missing release image is refused before any change" \
    "$([ "$status" -ne 0 ] && grep -c "required image $project-unavailable .*Nothing was changed" "$work/restore.log")" "1"
check "the missing image error names an explicit build command" \
    "$(grep -c 'docker compose .* build server' "$work/restore.log")" "1"
check "the refused restore did not build the missing image" \
    "$(docker image inspect "$project-unavailable" > /dev/null 2>&1 && echo built || echo absent)" "absent"
check "the refused restore did not restart the server" \
    "$(docker inspect --format '{{.State.StartedAt}}' "$(compose ps -q server)")" "$before_missing"

# A backup of another schema than the one of the server binary is refused before a
# container is stopped (ADR 0018). The container that states the schema of the image is no
# container of a service: the call that starts it is kept, for its name and its limits
# (ADR 0015).
of_server=$(sed -n 's/^schema //p' "$work/backup/schema")
in_front "schema-version" "        printf '%s\\n' \"\$*\" > '$work/schema-call'"
for other in newer earlier; do
    cp -R "$work/backup" "$work/$other"
    if [ "$other" = newer ]; then
        echo "schema $((of_server + 1))" > "$work/$other/schema"
    else
        echo "schema $((of_server - 1))" > "$work/$other/schema"
    fi
    checksums "$work/$other" database.dump files.tar env left-out schema
    status=0
    PATH="$work/bin:$PATH" ./restore.sh local.yaml "$work/$other" > "$work/restore.log" 2>&1 || status=$?
    check "a restore of a backup with the schema of a release that is $other is refused" \
        "$([ "$status" -ne 0 ] && grep -c "a\(n\)\{0,1\} $other release wrote the backup. Nothing was changed" "$work/restore.log")" "1"
    check "that restore stopped nothing" "$(compose ps --status running --format '{{.Service}}' server)" "server"
    rm -rf "${work:?}/$other"
done
check "the container that states the schema has a name of the project, a memory limit, a CPU limit and a limit of processes" \
    "$(grep -c -E -- "--name $project-server-schema-[0-9]+ .*--memory [^ ]+ --cpus [^ ]+ --pids-limit [0-9]+ " "$work/schema-call" || true)" "1"
cp -R "$work/backup" "$work/unlisted-schema"
checksums "$work/unlisted-schema" database.dump files.tar env left-out
status=0
./restore.sh local.yaml "$work/unlisted-schema" > "$work/restore.log" 2>&1 || status=$?
check "a restore without a checksum of the file schema is refused" "$([ "$status" -ne 0 ] && grep -c 'has no checksum of schema' "$work/restore.log")" "1"

# A backup whose copy of the database was cut has the right checksums and fails while it is
# staged: nothing is replaced, and the staged parts are removed.
cp -R "$work/backup" "$work/cut-database"
head -c 20000 "$work/backup/database.dump" > "$work/cut-database/database.dump"
checksums "$work/cut-database" database.dump files.tar env left-out schema
compose exec -T server sh -c 'echo newer > /var/lib/junto/attachments/after-the-backup' < /dev/null
status=0
./restore.sh local.yaml "$work/cut-database" > "$work/restore.log" 2>&1 || status=$?
check "a restore of a copy of the database that was cut fails before anything is replaced" \
    "$([ "$status" -ne 0 ] && grep -c 'failed before anything was replaced. The database and the files are as they were' "$work/restore.log")" "1"
check "the output of that restore holds no secret" "$(secrets_in "$work/env" "$work/restore.log")" "0"
check "no staged database is left" "$(sql "select count(*) from pg_database where datname = 'junto_restore'")" "0"
compose up -d --wait --wait-timeout 300 postgres server
check "after the failed restore the server is the same" "$(server_id)" "$first_id"
check "after the failed restore the files are as they were" \
    "$(compose exec -T server sh -c 'cat /var/lib/junto/attachments/after-the-backup; ls -A /var/lib/junto/attachments | grep -c restore' < /dev/null | tr '\n' ' ')" \
    "newer 0 "

# A new, empty deployment with other secrets, as on a new host.
compose down -v --timeout 20
project="$project-restored"
export COMPOSE_PROJECT_NAME="$project"
settings "$work/env"
compose up -d --no-build --pull never --wait --wait-timeout 300 postgres server
second_id=$(server_id)
check "the new deployment is another server" "$([ -n "$second_id" ] && [ "$second_id" != "$first_id" ] && echo other)" "other"
# What the other server left: an export, a transcription job in the spool, and a partial
# file of the recorder.
compose exec -T server sh -c 'echo export > /var/lib/junto/exports/of-the-other-server; mkdir /var/lib/junto/spool/of-the-other-server' < /dev/null
compose run --rm --no-deps -T --entrypoint sh recorder -c 'echo audio > /home/egress/tmp/of-the-other-server' < /dev/null

# The restore is ended by force while its container unpacks the archive. The program in
# front of docker gives that container the first half of the archive, waits until a staged
# directory is on the disk, and ends the script; the container stays and waits for the rest
# of the archive, as one does after the end of a script whose input is still open.
cp "$work/backup/env" "$work/env"
compose exec -T postgres psql -U junto -d postgres -q -c "alter system set log_statement = 'all'" -c 'select pg_reload_conf()' < /dev/null > /dev/null
half=$(($(wc -c < "$work/backup/files.tar") / 2))
in_front " --transform " "        echo \"\$\$\" > '$work/unpacking'
        rm -f '$work/feed'
        mkfifo '$work/feed'
        '$real' \"\$@\" < '$work/feed' > '$work/unpacking.log' 2>&1 &
        client=\$!
        exec 3> '$work/feed'
        head -c $half '$work/backup/files.tar' >&3
        tries=0
        until '$real' exec \"\$('$real' ps -q --filter label=com.docker.compose.project=$project --filter label=junto.script=restore)\" sh -c 'ls -A /var/lib/junto/attachments/.restore | grep -q .' < /dev/null > /dev/null 2>&1; do
            tries=\$((tries + 1))
            if [ \"\$tries\" -ge 150 ]; then
                echo 'the container of the restore unpacked nothing in 30 seconds' >&2
                exit 1
            fi
            sleep 0.2
        done
        kill -KILL \"\$PPID\"
        wait \"\$client\"
        exit 0"
status=$(in_background "$work/restore-unpacking.log" ./restore.sh local.yaml "$work/backup")
check "the restore was ended by force while it unpacked" "$status" "137"
check "a container of that restore still unpacks the archive" "$(restore_containers)" "1"
check "after it, the database junto is there, beside the staged database" "$(databases junto) $(databases junto_restore)" "1 1"
compose up -d --wait --wait-timeout 300 postgres server
check "a server that is started then serves the data from before the restore" "$(server_id)" "$second_id"
check "and its export is still there" "$(compose exec -T server ls /var/lib/junto/exports < /dev/null)" "of-the-other-server"

# The second run ends that container, and is ended by force when the files were replaced and
# the database has not got its name yet.
in_front "find exports spool" "        '$real' \"\$@\"
        kill -KILL \"\$PPID\"
        exit 1"
status=$(in_background "$work/restore.log" ./restore.sh local.yaml "$work/backup")
check "the second run ended the container of the first run" \
    "$(grep -c 'restore: a container of an earlier run of this script still runs. It is ended.' "$work/restore.log") $(restore_containers)" "1 0"
tries=0
while kill -0 "$(cat "$work/unpacking")" 2> /dev/null && [ "$tries" -lt 50 ]; do
    tries=$((tries + 1))
    sleep 0.2
done
check "the client of that container has ended" "$(kill -0 "$(cat "$work/unpacking")" 2> /dev/null && echo runs)" ""
check "the second run was ended by force" "$status" "137"
check "the restore that was ended did not finish" "$(grep -c 'restore: done' "$work/restore.log" || true)" "0"
check "after it, the staged files have taken their places and the exports are deleted" \
    "$(compose run --rm --no-deps -T --entrypoint sh server -c 'ls -A /var/lib/junto/attachments | grep -c restore; ls -A /var/lib/junto/exports | wc -l' < /dev/null 2>/dev/null | tr '\n' ' ')" \
    "0 0 "
check "after it, no database has the name junto" "$(databases junto)" "0"
compose up -d postgres server
tries=0
until compose logs --no-log-prefix server 2>/dev/null | grep -q 'database "junto" does not exist'; do
    tries=$((tries + 1))
    if [ "$tries" -ge 60 ]; then
        break
    fi
    sleep 2
done
check "a server that is started then does not start, and its log names the database" \
    "$(compose logs --no-log-prefix server 2>/dev/null | grep -c -m 1 'database "junto" does not exist')" "1"
check "that server is not healthy" "$(docker inspect --format '{{.State.Health.Status}}' "$(compose ps -a -q server)" | grep -c '^healthy$' || true)" "0"

# The third run restores everything again.
./restore.sh local.yaml "$work/backup" > "$work/restored.log" 2>&1 || { cat "$work/restored.log"; exit 1; }
check "the third run of the restore ends" "$(grep -c 'restore: done' "$work/restored.log")" "1"
for service in server init; do
    check "the second project did not build its own $service image" \
        "$(docker image inspect "$project-$service" > /dev/null 2>&1 && echo built || echo absent)" "absent"
done
for log in restore-unpacking restore restored; do
    check "the output of the restore ($log.log) holds no secret" "$(secrets_in "$work/env" "$work/$log.log")" "0"
done
compose up -d --wait --wait-timeout 300 postgres server
check "after the restore the server has the identifier of the backup" "$(server_id)" "$first_id"
storage "after the restore"
check "the role of the server owns the restored database, and every table, sequence and routine in it" \
    "$(compose exec -T postgres psql -U junto -d junto -At -c "select (select datdba::regrole from pg_database where datname = 'junto'), (select count(*) from pg_class where relnamespace = 'public'::regnamespace and relowner = r) > 0, (select count(*) from pg_class where relnamespace = 'public'::regnamespace and relowner <> r) + (select count(*) from pg_proc where pronamespace = 'public'::regnamespace and proowner <> r) from (select 'junto_server'::regrole::oid as r) role" < /dev/null)" \
    "junto_server|t|0"
check "the restore emptied the spool of transcription jobs" "$(compose exec -T server sh -c 'cd /var/lib/junto/spool && ls -A | wc -l' < /dev/null | tr -d ' ')" "0"
check "the restore emptied the temporary directory of the recorder" \
    "$(compose run --rm --no-deps -T --entrypoint sh recorder -c 'cd /home/egress/tmp && ls -A | wc -l' < /dev/null 2>/dev/null | tr -d ' ')" "0"
driver_check verify --set "backup_started=$started" --backup "$work/backup" --restore-log "$work/restored.log"
check "the restore explains the directories that were changed in the last 24 hours" \
    "$(grep -c 'restore: a line "skip ... changed_recently" names a directory that was changed in the last 24 hours' "$work/restored.log")" "1"
# PostgreSQL wrote every statement of the three runs to its log, among them the statement
# that gives the role of the server its password (ADR 0022).
# The container of PostgreSQL was created with this project, so its whole log is read.
compose logs --no-log-prefix postgres > "$work/postgres.log" 2>&1
check "the log of PostgreSQL holds the statements of the restores" \
    "$([ "$(grep -c -i 'statement: create database junto_restore' "$work/postgres.log")" -ge 3 ] && echo logged)" "logged"
check "the log of PostgreSQL holds no secret" "$(secrets_in "$work/env" "$work/postgres.log")" "0"

# A fourth run gets the stop signal while it lists the directories that no row names, after
# the rename. It states that the restore is complete and how to list them.
in_front " unnamed-files" "        kill -TERM \"\$(cat '$work/script')\""
status=$(in_background "$work/restore.log" ./restore.sh local.yaml "$work/backup")
check "a restore that gets the stop signal while it lists the directories ends with the code 130" "$status" "130"
check "it states that the data was replaced and the restore is complete" \
    "$(grep -c 'restore: the data was replaced, and the restore is complete. The list of the directories that no row names did not end.' "$work/restore.log")" "1"
check "it did not finish" "$(grep -c 'restore: done' "$work/restore.log" || true)" "0"
check "the restored database has the name junto, and no staged database is left" "$(databases junto) $(databases junto_restore)" "1 0"
compose up -d --wait --wait-timeout 300 postgres server
check "after it, the server has the identifier of the backup" "$(server_id)" "$first_id"
listed=$(sed -n 's/^restore: list them after the start: //p' "$work/restore.log")
check "it names the command that lists the directories, with the settings file and the project of the run" "$listed" \
    "docker compose --env-file '$work/env' -p '$project' -f local.yaml exec server junto-server unnamed-files"
check "that command lists the directories that the complete run listed" \
    "$(eval "$listed" < /dev/null | LC_ALL=C sort | tr '\n' ' ')" \
    "$(grep -E '^(unnamed|skip) ' "$work/restored.log" | LC_ALL=C sort | tr '\n' ' ')"

# A fifth run in which the listing fails, with a settings file whose path holds a space. The
# restore is complete, and the commands that it prints work when they are copied.
spaced="$work/the settings/env"
mkdir "$work/the settings"
cp "$work/env" "$spaced"
in_front " unnamed-files" "        echo 'the listing failed' >&2
        exit 1"
status=$(in_background "$work/restore.log" env JUNTO_ENV_FILE="$spaced" ./restore.sh local.yaml "$work/backup")
check "a restore whose listing fails ends" "$status $(grep -c 'restore: done' "$work/restore.log")" "0 1"
check "it states that it could not list the directories, and that the restore is complete" \
    "$(grep -c 'restore: the server could not list the directories that no row of the restored database names (junto-server unnamed-files). The restore is complete.' "$work/restore.log")" "1"
listed=$(sed -n 's/^restore: list them after the start: //p' "$work/restore.log")
check "it names the command that lists them, with the quoted settings file and the project" "$listed" \
    "docker compose --env-file '$spaced' -p '$project' -f local.yaml exec server junto-server unnamed-files"
check "its command to start the deployment names them too" "$(sed -n 's/^restore: done. Start the deployment: //p' "$work/restore.log")" \
    "docker compose --env-file '$spaced' -p '$project' -f local.yaml up -d"
started=0
eval "$(sed -n 's/^restore: done. Start the deployment: //p' "$work/restore.log") --wait --wait-timeout 300 postgres server" > /dev/null 2>&1 || started=$?
check "that command, copied, starts the deployment" "$started" "0"
compose up -d --wait --wait-timeout 300 postgres server
check "after the start with that command, the server has the identifier of the backup" "$(server_id)" "$first_id"
check "the listing command, copied, lists the directories that the complete run listed" \
    "$(eval "$listed" < /dev/null | LC_ALL=C sort | tr '\n' ' ')" \
    "$(grep -E '^(unnamed|skip) ' "$work/restored.log" | LC_ALL=C sort | tr '\n' ' ')"

# A backup that expired while its files were copied is not a backup: the server deleted
# files again. The test ends the backup in the database after the archive was written.
in_front "--verbatim-files-from" "        code=0
        '$real' \"\$@\" || code=\$?
        '$real' compose --env-file '$work/env' -f local.yaml exec -T postgres psql -U junto -d junto -q -c \"update backups set started_at = now() - interval '2 days', expires_at = now() - interval '1 day'\" < /dev/null > /dev/null 2>&1
        exit \$code"
status=0
PATH="$work/bin:$PATH" ./backup.sh local.yaml "$work/expired" > "$work/backup.log" 2>&1 || status=$?
check "a backup that expired during the copy fails" "$([ "$status" -ne 0 ] && grep -c 'backup: the backup expired' "$work/backup.log")" "1"
check "it leaves no directory" "$([ -e "$work/expired" ] && echo exists)" ""

check "the backup that expired is stored until the next backup begins" \
    "$(compose exec -T postgres psql -U junto -d junto -At -c 'select count(*) from backups where expires_at <= now()' < /dev/null)" "1"

# The directories that the restore listed get a last change of two days ago. The next backup
# removes them before it begins: no row names them, and they are older than 24 hours.
unnamed=$(sed -n -E 's/^(unnamed|skip) ((attachments|recordings)\/[0-9a-f-]{36})( changed_recently)?$/\2/p' "$work/restored.log")
printf '%s\n' "$unnamed" | compose exec -T server sh -c 'cd /var/lib/junto && while IFS= read -r directory; do touch -d "2 days ago" "$directory" || exit 1; done'
# 40 000 further directories without a row, two days old.
generated=$(compose exec -T server sh -c 'cd /var/lib/junto/attachments || exit 1
names=$(od -An -v -tx1 -N 640000 /dev/urandom | tr -d " \n" | fold -w 32 | sed -E "s/^(.{8})(.{4})(.{4})(.{4})(.{12})$/\1-\2-\3-\4-\5/")
printf "%s\n" "$names" | xargs mkdir
printf "%s\n" "$names" | xargs touch -d "2 days ago"
printf "attachments/%s\n" $names' < /dev/null)
check "40 000 old directories without a row were made" "$(printf '%s\n' "$generated" | grep -c .)" "40000"
unnamed="$unnamed
$generated"
on_disk() {
    printf '%s\n' "$unnamed" | compose exec -T server sh -c 'cd /var/lib/junto && while IFS= read -r directory; do [ ! -e "$directory" ] || echo "$directory"; done'
}
removals() {
    compose exec -T server sh -c 'cat /proc/[0-9]*/cmdline 2>/dev/null | tr "\000" " " | grep -c "[u]nnamed-files --remove"' < /dev/null
}

# A backup that gets SIGINT in its process group, as from Ctrl-C, while the server removes
# those directories, which is before the backup begins. The docker client of the removal gets
# the signal too. `docker compose exec` does not pass the signal on, so the command in the
# server container runs on to its end. The program in front of docker runs the removal in a
# shell that stops itself before it becomes the removal, so that the removal is held until the
# checks below have run, whatever the speed of the disk. The program sends the signal once
# that shell is stopped, and states whether it was.
cat > "$work/held" <<HELD
#!/bin/sh
# held [<signal>]: sends the signal to the held removal in the server container, and prints the
# number of its processes that are stopped.
exec '$real' compose --env-file '$work/env' -f local.yaml exec -T server sh -c '
    for process in /proc/[0-9]*; do
        case "\$(tr "\\\\000" " " < "\$process/cmdline" 2>/dev/null)" in
            *"unnamed-file"[s]" --remov"[e]*) ;;
            *) continue ;;
        esac
        [ -z "\$1" ] || kill -"\$1" "\${process#/proc/}"
        case "\$(cut -d ")" -f 2 "\$process/stat" 2>/dev/null)" in " T "*) echo stopped ;; esac
    done | grep -c stopped; true' sh "\${1:-}" < /dev/null
HELD
chmod +x "$work/held"
in_front " unnamed-files" "        for argument do
            shift
            if [ \"\$argument\" = junto-server ]; then
                set -- \"\$@\" sh -c 'kill -STOP \$\$; exec junto-server \"\$@\"' sh
            else
                set -- \"\$@\" \"\$argument\"
            fi
        done
        '$real' \"\$@\" &
        call=\$!
        trap : INT
        held=0
        tries=0
        while [ \"\$held\" = 0 ] && kill -0 \"\$call\" 2>/dev/null && [ \"\$tries\" -lt 100 ]; do
            held=\$('$work/held' 2>/dev/null)
            tries=\$((tries + 1))
        done
        if [ \"\$held\" = 1 ]; then echo active > '$work/removal'; else echo \"stopped: \$held\" > '$work/removal'; fi
        kill -INT -- -\"\$(cat '$work/script')\"
        wait \"\$call\"
        exit \$?"
status=$(in_group "$work/backup.log" ./backup.sh local.yaml "$work/stopped")
check "the removal of the server ran when the backup got SIGINT" "$(cat "$work/removal")" "active"
check "the removal in the server container still ran after the end of the script" "$(removals)" "1"
check "a backup that gets SIGINT in its process group during the removal ends with the code 130" "$status" "130"
check "it states that no backup was written" "$(grep -c 'backup: no backup was written.' "$work/backup.log")" "1"
check "it leaves no directory" "$([ -e "$work/stopped" ] && echo exists)" ""
check "it began no backup: the backup that expired is still the one stored backup" \
    "$(compose exec -T postgres psql -U junto -d junto -At -c 'select count(*) from backups' < /dev/null)" "1"
"$work/held" CONT > /dev/null
ends=$(($(date +%s) + 300))
while [ "$(removals)" != 0 ] && [ "$(date +%s)" -lt "$ends" ]; do
    sleep 1
done
check "the removal in the server container ended within 300 seconds" "$(removals)" "0"
check "the server runs" "$(compose ps --status running --format '{{.Service}}' server)" "server"
remaining=$(on_disk)
check "the removal ran to its end: no old directory without a row is left" "$(printf '%s' "$remaining" | grep -c . || true)" "0"
# A complete attachment and a finished recording whose directories are not on the disk: the
# backup is written, names the two directories, and ends with the code 4.
lost=$(compose exec -T postgres psql -U junto -d junto -At -c "select storage_id from attachments where complete and removed_at is null order by id limit 1" < /dev/null)
lost_recording=$(compose exec -T postgres psql -U junto -d junto -At -c "select id from recordings where state = 'ready' order by id limit 1" < /dev/null)
compose exec -T server rm -rf "/var/lib/junto/attachments/$lost" "/var/lib/junto/recordings/$lost_recording" < /dev/null
status=0
./backup.sh local.yaml "$work/incomplete" > "$work/backup.log" 2>&1 || status=$?
check "a backup without the directory of a complete attachment and of a finished recording ends with the code 4" "$status" "4"
check "that backup names the two directories and no other" "$(LC_ALL=C sort "$work/incomplete/left-out" 2>/dev/null | grep '^absent ' | tr '\n' ' ')" \
    "absent attachments/$lost absent recordings/$lost_recording "
check "that backup has its six files with the right checksums" \
    "$(cd "$work/incomplete" && LC_ALL=C ls -A | tr '\n' ' ' && { sha256sum -c SHA256SUMS 2>/dev/null || shasum -a 256 -c SHA256SUMS; } | grep -c ': OK$')" \
    "SHA256SUMS database.dump env files.tar left-out schema 5"
check "that backup removed what the stopped backup left, which is nothing, and states each" \
    "$(grep '^removed ' "$work/backup.log" | sed 's/^removed //' | LC_ALL=C sort | tr '\n' ' ')" "$(printf '%s' "$remaining" | grep . | LC_ALL=C sort | tr '\n' ' ')"
check "none of the old directories without a row is on the disk" "$(on_disk | wc -l | tr -d ' ')" "0"
check "the output of that backup holds no secret" "$(secrets_in "$work/env" "$work/backup.log")" "0"
check "no backup holds deletions back after it" "$(compose exec -T postgres psql -U junto -d junto -At -c 'select count(*) from backups' < /dev/null)" "0"

# The same deployment without a recorder: a backup leaves the recordings out and names them,
# and a restore needs no recorder and leaves their directories as they are.
without() {
    docker compose --env-file "$work/env" -f local.yaml -f without-recorder.yaml "$@"
}
recordings_on_disk() {
    without run --rm --no-deps -T --entrypoint sh server -c 'ls -1 /var/lib/junto/recordings' < /dev/null 2>/dev/null | LC_ALL=C sort | tr '\n' ' '
}
without up -d --wait --wait-timeout 180 server > /dev/null 2>&1 || true
kept=$(recordings_on_disk)
status=0
./backup.sh local.yaml:without-recorder.yaml "$work/without" > "$work/backup.log" 2>&1 || status=$?
# The code 4 is for the attachment that the test deleted above. No recording counts as lost.
check "a server without a recorder has a backup, which names the lost attachment only" \
    "$status $(grep '^absent ' "$work/without/left-out")" "4 absent attachments/$lost"
check "that backup names each recording that has files as not on this server" \
    "$(grep -c '^skip recordings/.* on_another_host$' "$work/without/left-out")" \
    "$(compose exec -T postgres psql -U junto -d junto -At -c "select count(*) from recordings where state in ('ready', 'partly_failed')" < /dev/null)"
status=0
JUNTO_RECORDER_IMAGE="$project-unavailable" ./restore.sh local.yaml:without-recorder.yaml "$work/without" > "$work/restore.log" 2>&1 || { status=$?; cat "$work/restore.log"; }
check "its restore ends without a recorder" "$status" "0"
check "that restore states the start with both files" "$(grep -c -- '-f local.yaml -f without-recorder.yaml up -d$' "$work/restore.log")" "1"
check "that restore left the directories of the recordings" "$(recordings_on_disk)" "$kept"
without up -d --wait --wait-timeout 180 server > /dev/null 2>&1 || true
check "the server runs after it" "$(without ps --status running --format '{{.Service}}' server)" "server"

if [ "$failures" -eq 0 ]; then
    echo "all checks passed"
else
    echo "$failures check(s) failed"
    exit 1
fi
