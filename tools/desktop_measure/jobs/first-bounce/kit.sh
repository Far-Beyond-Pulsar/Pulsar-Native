#!/usr/bin/env bash
# A copy of the kit's run.sh, unchanged below this line.
# run.sh <interior_walk.exe> <checkout> <out folder> <bistro file>: the bar, standing, 1920x1080, view 23, parts of
# GI switched off in the shaders on disk; 24 pictures from frame 640 on, 64 frames apart, averaged.
set -u
K=$(cd "$(dirname "$0")" && pwd); EXE=$1; C=$2; mkdir -p "$3"; OUT=$(cd "$3" && pwd)
PY=${PYTHON:-python}
export HELIO_WALK_SCENE="$4" HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 HELIO_TSR=native HELIO_DEBUG_MODE=23
export HELIO_WINDOW_WIDTH=1920 HELIO_WINDOW_HEIGHT=1080 HELIO_CAPTURE_FRAME=640 HELIO_CAPTURE_FRAMES=24 HELIO_CAPTURE_EVERY=64
export HELIO_SHADER_HOT_RELOAD=1 HELIO_SHADER_FROM_DISK=1
go() {
    n=$1; shift
    "$PY" "$K/parts.py" "$C/plugins/vendor/gi" "$C/crates/renderer/helio" "$@" || return 1
    mkdir -p "$OUT/$n"
    HELIO_CAPTURE="$OUT/$n/f.png" "$EXE" > "$OUT/$n.log" 2>&1; echo "$n: exit $?"
    "$PY" "$K/mean.py" "$OUT/$n" "$OUT/$n.npz"
}
go one one
go one-nolimit one nolimit
go one-nolimit-nolamps one nolimit nolamps
go one-nolimit-noguide one nolimit noguide
go two two
go all
go all-nolimit nolimit
"$PY" "$K/parts.py" "$C/plugins/vendor/gi" "$C/crates/renderer/helio"
