#!/usr/bin/env bash
# keep.sh <who> <label>   from a slot: copies the release executables and their libraries to kept/<who>-<label>,
# so a "before" build survives building "after" in the same slot. Use it with render-regress run --exe-dir.
here=$(cd "$(dirname "$0")" && pwd); . "$here/env.sh"
[ -n "$1" ] && [ -n "$2" ] || { echo "usage: keep.sh <who> <label>" >&2; exit 64; }
out="/d/pulsar-builds/kept/$1-$2"; [ -e "$out" ] && { echo "$out exists" >&2; exit 1; }
mkdir -p "$out" && cd "$(cygpath "$CARGO_TARGET_DIR")/release" && cp ./*.exe ./*.dll "$out/" && { [ -z "$(ls examples/*.exe 2>/dev/null)" ] || cp examples/*.exe "$out/"; }
git -C "$OLDPWD" rev-parse HEAD > "$out/commit.txt"; cygpath -m "$out"
