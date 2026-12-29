#!/usr/bin/env bash
# gpu.sh <who> <command> [args...]   one GPU run at a time, with private per-user folders (home.sh). For timings call it inside quiet.sh.
here=$(cd "$(dirname "$0")" && pwd); . "$here/lock.sh"; lock_usage "$@"; . "$here/env.sh"
who=$1; shift
if [ -z "$LOCK_QUIET" ] || [ "$(cat "$lock_root/gpu.lock/token" 2>/dev/null)" != "$LOCK_QUIET" ]; then lock_wait "$who" gpu; export LOCK_QUIET=$lock_token; fi
. "$here/home.sh"; "$@"
