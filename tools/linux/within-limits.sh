#!/bin/sh
# Runs before the command of the build container, as root and as its process 1 (ADR 0905):
#     within-limits.sh <target> <target name> <target GiB> <cargo> <cargo name> <cargo GiB> <free GiB> -- <command>...
# The lock of the volumes is a flock on the top directory of the target volume, opened here on
# descriptor 9. volumes.py keeps the volumes within their limits and takes the shared lock; a process
# that only sleeps then holds it until the container ends, and the command replaces this script with
# the same descriptors, environment, signal state and standard input as without it.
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
sleep infinity </dev/null >/dev/null 2>&1 &
exec 9<&-
shift 8
exec "$@"
