#!/bin/sh
# Runs before the command of the build container, as root and as its process 1 (ADR 0905):
#     within-limits.sh <target> <target name> <target GiB> <cargo> <cargo name> <cargo GiB> <free GiB> -- <command>...
# The lock of the volumes is a flock on the top directory of the target volume, opened here on
# descriptor 9. volumes.py keeps the volumes within their limits, takes the shared lock and starts a
# process that only sleeps and holds it until the container ends; the command then replaces this
# script with the same descriptors, except a descriptor 9 of the caller, and the same environment,
# signal state and standard input as without it.
set -u
if [ "$#" -lt 9 ] || [ "$8" != -- ]; then
    echo "The build does not start: within-limits.sh needs 7 values, -- and a command" >&2
    exit 75
fi
command exec 9<"$1" || { echo "The build does not start: $1 was not opened" >&2; exit 75; }
status=0
python3 "$(dirname -- "$0")/volumes.py" check 9 "$1" "$2" "$3" "$4" "$5" "$6" "$7" </dev/null || status=$?
case "$status" in
    0) ;;
    75) exit 75 ;;
    *) echo "The build does not start: the check of the volumes ended with status $status" >&2; exit 75 ;;
esac
exec 9<&-
shift 8
exec "$@"
