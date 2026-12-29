#!/usr/bin/env bash
# build.sh <who> <command> [args...]   low priority; two builds at a time while memory allows (settings.sh). Never while a timing runs.
here=$(cd "$(dirname "$0")" && pwd); . "$here/lock.sh"; lock_usage "$@"; . "$here/env.sh"
who=$1; shift; lock_wait "$who" build build2
free=$(df -BG --output=avail /d | tail -1 | tr -dc 0-9); [ "$free" -ge "$QUEUE_MIN_DISK_GB" ] || { echo "only $free GB free on D:, clean up first" >&2; exit 75; }
nice -n 10 "$@"
