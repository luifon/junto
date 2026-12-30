#!/bin/sh
# Runs the CI jobs of a commit on a Linux host and on a Windows machine over SSH and on this
# macOS machine, and prints their results (ADR 0905).
#
#   ci.sh run <commit> [job...]     sends the commit to the Linux host and to the Windows
#                                   machine and starts their jobs there, detached: the runs
#                                   continue when this machine sleeps or the connection
#                                   drops. Prints the run names. With jobs, only the runners
#                                   that have them. Without jobs, tools/ci/changes.py selects
#                                   from the change since the merge base with main the jobs
#                                   that run, run only their Python unit tests, or are
#                                   skipped; --all runs every job.
#   ci.sh local <commit> [job...]   runs the macOS jobs here, through tools/serial.sh, with
#                                   the same selection.
#   ci.sh select <commit>           prints that selection: each job, run, python, skip or
#                                   (Windows) base+<part>+..., and the reason.
#   ci.sh status <commit or run>    prints each job of a run: passed, failed, running or
#                                   waiting, with its time, and copies the log of a failed
#                                   job to target/ci-logs/<run>/. For a commit: each job in
#                                   the latest run of the commit that has it, and whether
#                                   the commit passed. With JUNTO_CI_GITHUB_STATUS set to a
#                                   repository (owner/name), a commit whose jobs all have a
#                                   result also gets the commit status "junto-ci" there.
#   ci.sh forget <run>              removes a run, its ref and, when no other ref keeps it,
#                                   its commit from the runner that has it.
#   ci.sh setup-windows             installs the pinned tools of the Windows job on the
#                                   Windows machine (tools/windows/ci-setup.ps1 of this
#                                   working tree), elevated, and the firewall rule of the
#                                   LiveKit of the tests. Exit 3: Windows must restart first.
#
# The SSH alias of the Linux host and its CI directory come from JUNTO_CI_HOST and
# JUNTO_CI_DIR, in the environment or in .env.local of the repository. The Windows machine:
# JUNTO_CI_WINDOWS_HOST (address or SSH alias), JUNTO_CI_WINDOWS_DIR (a folder such as
# C:/junto-ci), and optionally JUNTO_CI_WINDOWS_USER and JUNTO_CI_WINDOWS_KEY (a private key
# file). The CI directory of this machine is JUNTO_CI_LOCAL_DIR (default ~/.cache/junto-ci).
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)

# The jobs of each runner. A commit has passed CI when each job of these lists passed in the
# latest run of the commit on its runner that has the job. An optional job runs only when
# "ci.sh run" names it, and does not decide whether a commit passed.
linux_jobs="rust-linux licences transcription-worker layout-page"
linux_optional_jobs="rust-linux-devices"
windows_optional_jobs="rust-windows-measure rust-windows-release"
macos_jobs="rust-macos deployment"
windows_jobs="rust-windows"
runners="linux macos windows"
jobs_of() {
    case "$1" in linux) echo "$linux_jobs" ;; macos) echo "$macos_jobs" ;; windows) echo "$windows_jobs" ;; esac
}
optional_jobs_of() {
    case "$1" in linux) echo "$linux_optional_jobs" ;; windows) echo "$windows_optional_jobs" ;; esac
}

# .env.local of this working tree, or else of the main working tree of the repository.
env_file=$root/.env.local
if [ ! -f "$env_file" ]; then
    env_file=$(git -C "$root" rev-parse --path-format=absolute --git-common-dir)/../.env.local
fi
# optional <name>: the value of a setting, empty when it is not set.
optional() {
    eval "value=\${$1:-}"
    if [ -z "$value" ] && [ -f "$env_file" ]; then
        value=$(sed -n "s/^$1=//p" "$env_file" | tail -n 1)
        value=${value#\"} value=${value%\"}
    fi
    printf '%s' "$value"
}
setting() {
    value=$(optional "$1")
    if [ -z "$value" ]; then
        echo "$1 is not set (environment or .env.local)" >&2
        exit 2
    fi
    printf '%s' "$value"
}
local_dir=${JUNTO_CI_LOCAL_DIR:-$HOME/.cache/junto-ci}

# Run and job names go into shell commands on the runner: letters, digits and "-" only.
checked() {
    case "$1" in '' | *[!A-Za-z0-9-]*) echo "not a run or job name: $1" >&2; exit 2 ;; esac
}
# A job of a run: <name>, <name>:python, <name>:base+<part>+... or <name>:skip (tools/ci/run-jobs.sh).
checked_job() {
    case "$1" in *:python | *:base | *:base+* | *:skip) checked "${1%%:*}" ;; *) checked "$1" ;; esac
}

# selection <commit>: each default job of every runner as tools/ci/changes.py selects it for the
# change from the merge base of the commit with main (for a commit of main, from its first
# parent): <job>, <job>:python, <job>:base+<part>+... or <job>:skip. The reasons go to the standard error. Without main
# or a parent, every job.
selection() {
    base=$(git -C "$root" merge-base main "$1" 2>/dev/null) || base=""
    if [ "$base" = "$1" ]; then base=$(git -C "$root" rev-parse --verify --quiet "$1^1") || base=""; fi
    if [ -z "$base" ]; then
        echo "no merge base with main: every job runs" >&2
        echo "$linux_jobs $macos_jobs $windows_jobs"
        return
    fi
    lines=$(cd "$root" && python3 tools/ci/changes.py "$base" "$1") || { echo "the selection failed: every job runs" >&2; echo "$linux_jobs $macos_jobs $windows_jobs"; return; }
    printf '%s\n' "$lines" | awk -F '\t' -v base="$base" 'NR == 1 { printf "jobs of the change since %.12s:\n", base } { printf "  %-22s %-7s %s\n", $1, $2, $3 }' >&2
    printf '%s\n' "$lines" | awk -F '\t' '{ printf "%s%s ", $1, ($2 == "run" ? "" : ":" $2) }'
}
host="" dir=""
linux_settings() {
    if [ -z "$host" ]; then
        host=$(setting JUNTO_CI_HOST)
        dir=$(setting JUNTO_CI_DIR)
    fi
}
# remote <command>: runs a shell command on the Linux host.
remote() { linux_settings; ssh -o BatchMode=yes "$host" "$1"; }

# The Windows machine. Its SSH server starts a command in the shell of the account (Windows
# PowerShell or cmd.exe). Shell commands go to the Bash of Git for Windows that the setup
# installed, which reads them from its standard input, so that no command text passes through
# the quoting rules of the account's shell.
windows_host="" windows_dir="" windows_user="" windows_key=""
windows_settings() {
    if [ -z "$windows_host" ]; then
        windows_host=$(setting JUNTO_CI_WINDOWS_HOST)
        windows_dir=$(setting JUNTO_CI_WINDOWS_DIR)
        # The folder goes unquoted into commands of the account's shell and of PowerShell.
        case "$windows_dir" in
            [A-Za-z]:/*) ;;
            *) echo "JUNTO_CI_WINDOWS_DIR is not a folder such as C:/junto-ci" >&2; exit 2 ;;
        esac
        case "$windows_dir" in
            *[!A-Za-z0-9:/_.-]*) echo "JUNTO_CI_WINDOWS_DIR has a character other than letters, digits and :/_.-" >&2; exit 2 ;;
        esac
        windows_user=$(optional JUNTO_CI_WINDOWS_USER)
        windows_key=$(optional JUNTO_CI_WINDOWS_KEY)
        case "$windows_key" in \~/*) windows_key=$HOME/${windows_key#\~/} ;; esac
        case "$windows_user" in *\"*) echo "JUNTO_CI_WINDOWS_USER has a quote" >&2; exit 2 ;; esac
    fi
}
# windows_ssh <program> <argument>...: runs ssh or scp with the options of the Windows
# machine. The user name can hold spaces; ssh reads a quoted value of an option.
windows_ssh() {
    windows_settings
    program=$1
    shift
    if [ -n "$windows_user" ]; then set -- -o "User=\"$windows_user\"" "$@"; fi
    if [ -n "$windows_key" ]; then set -- -o IdentitiesOnly=yes -i "$windows_key" "$@"; fi
    "$program" -o BatchMode=yes "$@"
}
# windows_bash <script>: runs a script in the Bash of the Windows machine.
windows_bash() {
    windows_settings
    printf '%s\n' "$1" | windows_ssh ssh "$windows_host" "$windows_dir/tools/git/bin/bash.exe -s"
}
# on <runner> <command>: runs a shell command in the CI directory of the runner.
on() {
    case "$1" in
        linux)
            linux_settings
            remote "cd '$dir' && $2" ;;
        windows)
            windows_settings
            windows_bash "cd '$windows_dir' && $2" ;;
        *)
            (mkdir -p "$local_dir" && cd "$local_dir" && sh -c "$2") ;;
    esac
}
commit_of() { git -C "$root" rev-parse --verify --quiet "$1^{commit}"; }

start() {
    runner=$1 commit=$(commit_of "$2") || { echo "no commit $2" >&2; exit 2; }
    shift 2
    if [ "$#" -eq 0 ]; then
        # shellcheck disable=SC2046 # the lists are words
        set -- $(jobs_of "$runner")
    fi
    for job in "$@"; do checked_job "$job"; done
    run=$(date -u +%Y%m%dT%H%M%SZ)-$(printf '%.12s' "$commit")-$runner
    if [ "$runner" = windows ] && [ -z "$(printf '%s\n' "$@" | grep -v ':skip$')" ]; then
        # Every job is skipped: the run is recorded on the machine without a start of its task.
        windows_settings
        here=$windows_dir/runs/$run
        now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
        records=""
        for job in "$@"; do records="$records$commit	${job%:skip}	$now	$now	0	-	0	skipped
"; done
        windows_bash "mkdir -p '$here' && cd '$here' && echo '$commit' >commit && echo '$*' >jobs &&
            printf '%s' '$records' >record.tsv && echo 0 >finished"
        echo "$run"
    elif [ "$runner" = windows ]; then
        windows_settings
        here=$windows_dir/runs/$run
        # The commit goes to the machine as a bundle with the ref refs/ci/<run>; run-jobs.sh
        # fetches it into its clone and removes it. The machine keeps no repository.
        files=$(mktemp -d)
        status=0
        git -C "$root" update-ref "refs/ci/$run" "$commit"
        git -C "$root" bundle create --quiet "$files/commit.bundle" "refs/ci/$run" || status=$?
        git -C "$root" update-ref -d "refs/ci/$run"
        if [ "$status" -eq 0 ]; then
            # A commit from before the Windows runner has neither file.
            git -C "$root" show "$commit:tools/ci/run-jobs.sh" >"$files/run-jobs.sh" 2>/dev/null \
                && git -C "$root" show "$commit:tools/windows/start-run.ps1" >"$files/start-run.ps1" 2>/dev/null \
                || { status=2; echo "the commit $commit has no Windows runner (tools/windows/start-run.ps1)" >&2; }
        fi
        if [ "$status" -eq 0 ]; then
            # start-run.ps1 starts start.sh in the desktop session of the account and waits for
            # the file "started".
            printf '%s\n' "cd '$here' && : >started && exec sh run-jobs.sh '$windows_dir' '$run' windows '$here/commit.bundle' $* </dev/null >runner.log 2>&1" \
                >"$files/start.sh"
            windows_bash "mkdir -p '$here' && echo '$commit' >'$here/commit' && echo '$*' >'$here/jobs'" \
                && windows_ssh scp -q "$files/commit.bundle" "$files/run-jobs.sh" "$files/start-run.ps1" \
                    "$files/start.sh" "$windows_host:$here/" \
                || {
                    status=$?
                    # start-run.ps1 has not run: the end of the run is recorded here, so that
                    # status reports it and forget removes it.
                    windows_bash "if [ -d '$here' ]; then cd '$here' && rm -f commit.bundle && echo $status >finished; fi" || true
                }
        fi
        if [ "$status" -eq 0 ]; then
            windows_ssh ssh "$windows_host" \
                "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $here/start-run.ps1 -Directory $windows_dir -Run $run" \
                || status=$?
            # start-run.ps1 ends with 1 or 2 only after it has recorded the end of the run. With
            # another status (the connection ended) the run can have started.
            case "$status" in
                0 | 1 | 2) ;;
                *) rm -rf "$files"
                   echo "the start of the run $run on the Windows machine ended with status $status; ci.sh status $run shows whether it runs" >&2
                   exit "$status" ;;
            esac
        fi
        rm -rf "$files"
        if [ "$status" -ne 0 ]; then echo "the run $run did not start on the Windows machine" >&2; exit "$status"; fi
        echo "$run"
    elif [ "$runner" = linux ]; then
        linux_settings
        remote "test -d '$dir/repo.git' || git init --quiet --bare '$dir/repo.git'"
        # A push and the removal of unnamed objects by "forget" take the same lock.
        git -C "$root" push --quiet --receive-pack="flock '$dir/repo.lock' git-receive-pack" \
            "$host:$dir/repo.git" "$commit:refs/ci/$run"
        remote "mkdir -p '$dir/runs/$run' && cd '$dir/runs/$run' &&
            echo '$commit' >commit && echo '$*' >jobs &&
            git --git-dir='$dir/repo.git' show '$commit:tools/ci/run-jobs.sh' >run-jobs.sh &&
            { setsid nohup sh run-jobs.sh '$dir' '$run' linux '$dir/repo.git' $* </dev/null >runner.log 2>&1 & }"
        echo "$run"
    else
        git -C "$root" update-ref "refs/ci/$run" "$commit"
        mkdir -p "$local_dir/runs/$run"
        echo "$commit" >"$local_dir/runs/$run/commit"
        echo "$*" >"$local_dir/runs/$run/jobs"
        git -C "$root" show "$commit:tools/ci/run-jobs.sh" >"$local_dir/runs/$run/run-jobs.sh"
        echo "$run"
        status=0
        sh "$local_dir/runs/$run/run-jobs.sh" "$local_dir" "$run" macos "$root" "$@" \
            >"$local_dir/runs/$run/runner.log" 2>&1 || status=$?
        (show "$run") || true
        return "$status"
    fi
}

# show <run> [job...]: prints the jobs of a run, or the named jobs of it; returns 0 when each of
# them passed, 1 when one failed or the run failed outside its jobs, 3 while one has not finished.
# A named optional job is shown and does not decide; without named jobs every job of the run
# decides.
show() {
    run=$1
    shift
    case "$run" in
        *-linux) runner=linux ;;
        *-macos) runner=macos ;;
        *-windows) runner=windows ;;
        *) echo "no run $run" >&2; return 2 ;;
    esac
    # The check of the end comes first: a run writes "finished" and its record before its
    # processes end, so the files that are read after the check show such a run as finished.
    files=$(on "$runner" "cd 'runs/$run' 2>/dev/null || exit 0
        $(ended_check "$runner" "$run")
        printf 'commit\t%s\n' \"\$(cat commit 2>/dev/null)\"
        printf 'jobs\t%s\n' \"\$(cat jobs 2>/dev/null)\"
        if [ -f current ]; then printf 'current\t%s\n' \"\$(cat current)\"; fi
        if [ -f finished ]; then printf 'finished\t%s\n' \"\$(cat finished)\"; fi
        if [ -f record.tsv ]; then sed 's/^/record\t/' record.tsv
        elif [ -f finished ] && [ -f runner.log ]; then tail -n 5 runner.log | sed 's/^/runner\t/'; fi")
    if [ -z "$files" ]; then echo "$run: no such run" >&2; return 2; fi
    commit=$(printf '%s\n' "$files" | sed -n 's/^commit\t//p')
    jobs=$(printf '%s\n' "$files" | sed -n 's/^jobs\t//p')
    current=$(printf '%s\n' "$files" | sed -n 's/^current\t//p')
    finished=$(printf '%s\n' "$files" | sed -n 's/^finished\t//p')
    ended=$(printf '%s\n' "$files" | sed -n 's/^ended\t//p')
    echo "run $run  commit $commit"
    result=0
    # A job of the run that failed explains a status of the run other than 0.
    job_failed=$(printf '%s\n' "$files" | awk -F '\t' '$1 == "record" && $6 != 0 { print "yes"; exit }')
    shown=$jobs optional=""
    if [ "$#" -gt 0 ]; then shown=$* optional=$(optional_jobs_of "$runner"); fi
    for job in $shown; do
        job=${job%%:*}
        # outcome: 1 when the job failed, 3 while it has not finished. The outcome of a named
        # optional job does not change the result.
        outcome="" kind=""
        case " $optional " in *" $job "*) kind="  (optional)" ;; esac
        line=$(printf '%s\n' "$files" | awk -F '\t' -v job="$job" '$1 == "record" && $3 == job' | tail -n 1)
        if [ -n "$line" ]; then
            status=$(printf '%s' "$line" | cut -f 6)
            seconds=$(printf '%s' "$line" | cut -f 8)
            time="$((seconds / 60))m$((seconds % 60))s"
            if [ "$(printf '%s' "$line" | cut -f 9)" = skipped ]; then
                printf '  %-22s skipped  (the change does not need it)%s\n' "$job" "$kind"
            elif [ "$status" = 0 ]; then
                printf '  %-22s passed   %s\n' "$job" "$time"
            else
                outcome=1
                logs="$root/target/ci-logs/$run"
                mkdir -p "$logs"
                on "$runner" "cat 'runs/$run/logs/$job.log'" >"$logs/$job.log" || true
                printf '  %-22s FAILED   %s  exit %s  log %s%s\n' "$job" "$time" "$status" "$logs/$job.log" "$kind"
            fi
        elif [ "$(printf '%s' "$current" | cut -f 1)" = "$job" ] && [ -z "$finished" ] && [ -n "$ended" ]; then
            printf '  %-22s ENDED    without a result, started %s%s\n' "$job" "$(printf '%s' "$current" | cut -f 2)" "$kind"
            outcome=1
        elif [ "$(printf '%s' "$current" | cut -f 1)" = "$job" ] && [ -z "$finished" ]; then
            printf '  %-22s running  since %s%s\n' "$job" "$(printf '%s' "$current" | cut -f 2)" "$kind"
            outcome=3
        elif [ -n "$finished" ] || [ -n "$ended" ]; then
            printf '  %-22s not run%s\n' "$job" "$kind"
            outcome=1
        else
            printf '  %-22s waiting%s\n' "$job" "$kind"
            outcome=3
        fi
        if [ -z "$kind" ] && [ -n "$outcome" ] && [ "$result" != 1 ]; then result=$outcome; fi
    done
    if [ -z "$finished" ] && [ -n "$ended" ]; then
        # A shown job without a record is ENDED or not run above.
        echo "  the processes of the run ended without its result (a logoff, a restart or a stop of Windows); ci.sh forget $run removes it"
        if [ -z "$job_failed" ] && [ "$(printf '%s\n' "$files" | grep -c '^record')" -ge "$(printf '%s' "$jobs" | wc -w)" ]; then
            result=1
        fi
    elif [ -z "$finished" ]; then
        [ "$result" -ne 0 ] || result=3
    elif [ "$finished" != 0 ] && ! printf '%s\n' "$files" | grep -q '^record'; then
        # The run ended before its first job: the reason is at the end of runner.log.
        echo "  the runner ended with status $finished before its first job; the end of runs/$run/runner.log:"
        printf '%s\n' "$files" | sed -n 's/^runner\t/    /p'
        result=1
    elif [ "$finished" != 0 ] && [ -z "$job_failed" ] && [ "$result" = 0 ]; then
        echo "  the runner ended with status $finished; see runs/$run/runner.log on the runner"
        result=1
    fi
    return "$result"
}

# ended_check <runner> <run>: for a Windows run without "finished", a shell command, run in the
# folder of the run, that prints "ended<tab>1" when "start-run.ps1 -Ended" states that the run
# no longer runs. A logoff, a restart or a stop of Windows ends the processes of a run before
# they write "finished". Empty for the other runners, whose runs are started by a process that
# writes "finished" on every end of its own. The caller reads "finished" after this command.
ended_check() {
    if [ "$1" = windows ]; then
        windows_settings
        printf '%s' "if [ ! -f finished ] && powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File start-run.ps1 -Directory '$windows_dir' -Run '$2' -Ended >/dev/null; then printf 'ended\t1\n'; fi"
    fi
}

# runs_of <runner> <commit>: each run of a commit on a runner, oldest first by the date at the
# start of its name, with its jobs: "<run><tab><job> <job>...".
runs_of() {
    on "$1" "for run in \$(ls runs 2>/dev/null | grep -- '-$(printf '%.12s' "$2")-$1\$' | sort); do
        printf '%s\t%s\n' \"\$run\" \"\$(cat \"runs/\$run/jobs\" 2>/dev/null)\"
    done" || true
}

# deciding_run <runs> <job> <every>: the latest of the runs (the output of runs_of) that has the
# job. With <every> "yes", a run whose jobs cannot be read has the job as well.
deciding_run() {
    printf '%s\n' "$1" | awk -F '\t' -v job="$2" -v every="$3" '$1 != "" { n = split($2, jobs, " "); if (n == 0 && every == "yes") last = $1; for (i = 1; i <= n; i++) { sub(/:.*/, "", jobs[i]); if (jobs[i] == job) last = $1 } } END { print last }'
}

# A commit has passed CI when each job of each runner passed in the latest run of the commit on
# that runner that has the job, so a run of only the jobs that failed completes an earlier run.
# The start of a run writes its jobs before the runner starts; a run whose jobs cannot be read
# has every job of its runner, so that it is not passed and an earlier run does not decide them.
status() {
    case "$1" in
        *-linux | *-macos | *-windows) (show "$1"); return ;;
    esac
    commit=$(commit_of "$1") || { echo "no commit or run $1" >&2; exit 2; }
    verdict=passed unfinished="" missing="" failures=""
    for runner in $runners; do
        listed=$(runs_of "$runner" "$commit")
        # The run that decides each job, and the jobs that each such run decides, in the order
        # of the runs.
        decided=""
        for job in $(jobs_of "$runner"); do
            run=$(deciding_run "$listed" "$job" yes)
            if [ -z "$run" ]; then
                echo "$runner: no run of $commit has $job"
                missing=yes
                [ "$verdict" = failed ] || verdict=incomplete
                continue
            fi
            decided="$decided$run $job
"
        done
        # The latest run of each optional job is shown with the runs above and decides nothing.
        shown=$decided
        for job in $(optional_jobs_of "$runner"); do
            run=$(deciding_run "$listed" "$job" no)
            if [ -n "$run" ]; then
                shown="$shown$run $job
"
            fi
        done
        for run in $(printf '%s' "$shown" | cut -d ' ' -f 1 | sort -u); do
            result=0
            # shellcheck disable=SC2046 # the jobs are words
            output=$(show "$run" $(printf '%s' "$shown" | awk -v run="$run" '$1 == run { print $2 }')) || result=$?
            printf '%s\n' "$output"
            # A run of only optional jobs decides no job.
            if ! printf '%s' "$decided" | cut -d ' ' -f 1 | grep -qx -- "$run"; then continue; fi
            if [ "$result" -eq 1 ]; then verdict=failed; fi
            if [ "$result" -eq 3 ]; then unfinished=yes; fi
            if [ "$result" -ne 0 ] && [ "$verdict" = passed ]; then verdict=incomplete; fi
            # The jobs that did not pass, for the commit status; a run that failed outside its
            # jobs counts as its runner.
            jobs=$(printf '%s\n' "$output" | awk -v runner="$runner" '!/\(optional\)/ && ($2 == "FAILED" || $2 == "ENDED" || ($2 == "not" && $3 == "run")) { printf " %s %s,", runner, $1 }')
            if [ "$result" -eq 1 ] && [ -z "$jobs" ]; then jobs=" $runner run,"; fi
            failures="$failures$jobs"
        done
    done
    echo "commit $commit: $verdict"
    if [ "$verdict" = passed ] || { [ "$verdict" = failed ] && [ -z "$unfinished" ] && [ -z "$missing" ]; }; then
        github_status "$commit" "$verdict" "$failures"
    fi
    [ "$verdict" = passed ]
}

# github_status <commit> <passed|failed> <failed jobs>: with JUNTO_CI_GITHUB_STATUS set to a
# repository, sets the commit status "junto-ci" of the commit there with gh: success when every
# job passed, failure with the jobs that did not pass. Without the setting, nothing.
github_status() {
    repository=$(optional JUNTO_CI_GITHUB_STATUS)
    [ -n "$repository" ] || return 0
    case "$repository" in
        */*/* | /* | */ | *[!A-Za-z0-9_./-]*) echo "JUNTO_CI_GITHUB_STATUS is not a repository owner/name: $repository" >&2; return 0 ;;
        */*) ;;
        *) echo "JUNTO_CI_GITHUB_STATUS is not a repository owner/name: $repository" >&2; return 0 ;;
    esac
    if [ "$2" = passed ]; then
        state=success description="every job passed on Linux, macOS and Windows"
    else
        list=${3%,}
        state=failure description="failed:${list:- the run}"
    fi
    # GitHub keeps at most 140 characters of a description.
    description=$(printf '%s' "$description" | cut -c 1-140)
    if gh api --method POST "repos/$repository/statuses/$1" -f "state=$state" -f context=junto-ci \
        -f "description=$description" >/dev/null; then
        echo "GitHub commit status junto-ci of $1: $state ($description)"
    else
        echo "the GitHub commit status of $1 could not be set" >&2
    fi
}

forget() {
    run=$1
    case "$run" in
        *-linux)
            linux_settings
            remote "cd '$dir' && test -f 'runs/$run/finished' || { echo 'the run has not finished' >&2; exit 1; }
                rm -rf 'runs/$run' && git --git-dir=repo.git update-ref -d 'refs/ci/$run' &&
                flock repo.lock sh -c 'git --git-dir=repo.git reflog expire --expire=now --all &&
                    git --git-dir=repo.git gc --quiet --prune=now'" ;;
        *-windows)
            windows_settings
            missing=$(on windows "if [ -d 'runs/$run' ] && [ ! -f 'runs/$run/finished' ] && [ ! -f 'runs/$run/start-run.ps1' ]; then
                cd 'runs/$run'
                if [ -f start ] || [ -f started ] || [ -f process ] || [ -f current ] || [ -f record.tsv ]; then echo missing
                else echo unknown; fi
                fi")
            if [ "$missing" = unknown ]; then
                echo 'the run has no start evidence; its upload may still be in progress' >&2
                return 1
            fi
            inspector=check-run.ps1
            windows_ssh scp -q "$root/tools/windows/start-run.ps1" \
                "$windows_host:$windows_dir/runs/$run/$inspector" || return 1
            on windows "cd 'runs/$run' || exit 1
                if ! powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File '$inspector' -Directory '$windows_dir' -Run '$run' -Forget; then
                    echo 'the run has not finished or its task could not be removed' >&2; exit 1
                fi
                cd ../.. && rm -rf 'runs/$run'" ;;
        *-macos)
            test -f "$local_dir/runs/$run/finished" || { echo 'the run has not finished' >&2; exit 1; }
            rm -rf "${local_dir:?}/runs/$run"
            git -C "$root" update-ref -d "refs/ci/$run" ;;
        *) echo "no run $run" >&2; exit 2 ;;
    esac
}

# run_remote <commit> [job...]: starts a run on each remote runner, or with jobs, on each
# remote runner that has one of them, with those of its jobs.
run_remote() {
    commit=$1
    shift
    if [ "$commit" = --all ]; then
        commit=$1
        shift
    elif [ "$#" -eq 0 ]; then
        full=$(commit_of "$commit") || { echo "no commit $commit" >&2; exit 2; }
        # shellcheck disable=SC2046 # the selected jobs are words
        set -- $(selection "$full")
    fi
    started=""
    for runner in linux windows; do
        wanted=$(jobs_of "$runner") picked=""
        wanted="$wanted $(optional_jobs_of "$runner")"
        for job in "$@"; do
            case " $wanted " in *" ${job%:*} "*) picked="$picked $job" ;; esac
        done
        if [ "$#" -gt 0 ] && [ -z "$picked" ]; then continue; fi
        # shellcheck disable=SC2086 # the picked jobs are words
        (start "$runner" "$commit" $picked)
        started="$started $runner"
    done
    if [ -z "$started" ]; then echo "no remote runner has the jobs $*" >&2; exit 2; fi
}

# setup_windows: copies tools/windows/ci-setup.ps1 of this working tree to the Windows machine
# and runs it there with Windows PowerShell.
setup_windows() {
    windows_settings
    windows_ssh ssh "$windows_host" \
        "powershell.exe -NoProfile -NonInteractive -Command New-Item -ItemType Directory -Force -Path $windows_dir | Out-Null"
    windows_ssh scp -q "$root/tools/windows/ci-setup.ps1" "$windows_host:$windows_dir/ci-setup.ps1"
    windows_ssh ssh "$windows_host" \
        "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $windows_dir/ci-setup.ps1 -Directory $windows_dir"
}

case "${1:-}" in
    run) shift; [ "$#" -ge 1 ] || set -- HEAD; run_remote "$@" ;;
    setup-windows) [ "$#" -eq 1 ] || { echo "usage: $0 setup-windows" >&2; exit 2; }; setup_windows ;;
    local)
        shift
        [ "$#" -ge 1 ] || set -- HEAD
        if [ "$1" = --all ]; then
            shift
            [ "$#" -ge 1 ] || set -- HEAD
        elif [ "$#" -eq 1 ]; then
            full=$(commit_of "$1") || { echo "no commit $1" >&2; exit 2; }
            picked=""
            for job in $(selection "$full"); do
                case " $macos_jobs " in *" ${job%:*} "*) picked="$picked $job" ;; esac
            done
            # shellcheck disable=SC2086 # the picked jobs are words
            set -- "$1" $picked
        fi
        start macos "$@" ;;
    select) [ "$#" -eq 2 ] || { echo "usage: $0 select <commit>" >&2; exit 2; }
        full=$(commit_of "$2") || { echo "no commit $2" >&2; exit 2; }
        { selection "$full" >/dev/null; } 2>&1 ;;
    status) [ "$#" -eq 2 ] || { echo "usage: $0 status <commit or run>" >&2; exit 2; }; checked "$2"; status "$2" ;;
    forget) [ "$#" -eq 2 ] || { echo "usage: $0 forget <run>" >&2; exit 2; }; checked "$2"; forget "$2" ;;
    *) sed -n '2,34p' "$0" >&2; exit 2 ;;
esac
