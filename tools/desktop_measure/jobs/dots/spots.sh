#!/usr/bin/env bash
# spots.sh, inside gpu.sh: the white spots of the bar on 839d72987, camera standing from the first frame. Normal view and view 250, without and with the path tracer beside, frames 60, 200, 600; then whichever is white without reflections and in view 31.
B=/d/pulsar-builds; O=$B/results/dots/spots; K=$B/kept/dots-branch; LD=$(cygpath "$(rustc --print target-libdir)"); mkdir -p $O; [ "$(head -c 9 $K/commit.txt)" = 839d72987 ] || { echo "not the branch"; exit 1; }
export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info WGPU_BACKEND=dx12 HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260 HELIO_WALK_SCENE=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 HELIO_CAPTURE_FRAMES=1
white() { python - "$(cygpath -m $1)" <<'P'
import sys; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
w,h,c,R=read(sys.argv[1]); print(f'{1e4*sum(sum(v>=250 for v in r[1::c]) for r in R)/(w*h):.1f}')
P
}
r() { # <name> <view> <tracer 0|1> <frame> [ENV=..]
  local n=$1 v=$2 t=$3 f=$4; shift 4; [ -e $O/$n.txt ] && return; ( [ $# = 0 ] || export "$@"; [ $v = 0 ] || export HELIO_DEBUG_MODE=$v; [ $t = 0 ] || export HELIO_REFERENCE_DUMP=$(cygpath -m $O/$n); export HELIO_CAPTURE=$(cygpath -m $O/$n.png) HELIO_CAPTURE_FRAME=$f
    cd $K; PATH="$PWD:$LD:$PATH" timeout -k 5 600 ./interior_walk.exe > $O/$n.log 2>&1 ); local e=$?; [ $e = 0 ] && white $O/$n.png > $O/$n.txt; echo "$n: exit $e, view $v, path tracer $t, frame $f, $*: at 250 or over $(cat $O/$n.txt 2>/dev/null) per 10,000"; }
for q in "normal 0 0 2" "view250 250 0 55" "view250-pt 250 1 55"; do set -- $q; for f in 60 200 600; do r $1-$f $2 $3 $f; done
  m=$(for f in 60 200 600; do echo "$(cat $O/$1-$f.txt) $f"; done | sort -rn | head -1); if awk -v m="${m% *}" -v l=$4 'BEGIN{exit !(m>l)}'; then f=${m#* }; echo "$1 is white, most at frame $f"; r $1-$f-reflections-off $2 $3 $f HELIO_GI_REFLECTIONS=off; r $1-$f-view31 31 $3 $f; else echo "$1 has no white spots (highest ${m% *})"; fi; done
