#!/usr/bin/env bash
# diag.sh, inside gpu.sh: the standing bar with each switch file (jobs/dots/diag/README): view 250 at frames 60, 200 and 600 with the path tracer's raw picture at 600, then the normal view for some. Stops if the first file doesn't show the spots.
B=/d/pulsar-builds; K=$B/kept/dots-diag; O=$B/results/dots/diag; D=$B/jobs/dots/diag; LD=$(cygpath "$(rustc --print target-libdir)"); mkdir -p $O; [ -e $K/commit.txt ] || { echo "not built"; exit 1; }
export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info WGPU_BACKEND=dx12 HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260 HELIO_WALK_SCENE=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240
white() { python - "$(cygpath -m $1)" <<'P'
import sys; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
w,h,c,R=read(sys.argv[1]); print(f'{1e4*sum(sum(v>=250 for v in r[1::c]) for r in R)/(w*h):.1f}')
P
}
r() { # <file> <view> <frame>
  local n=$1-view$2-$3; [ -e $O/$n.txt ] && return; ( export LOCAL_SUBST=$(cygpath -m $D/$1) HELIO_CAPTURE=$(cygpath -m $O/$n.png) HELIO_CAPTURE_FRAME=$3 HELIO_CAPTURE_FRAMES=1; [ $2 = 0 ] || export HELIO_DEBUG_MODE=$2; [ $2-$3 = 250-600 ] && export HELIO_REFERENCE_DUMP=$(cygpath -m $O/$n)
    cd $K; PATH="$PWD:$LD:$PATH" timeout -k 5 600 ./interior_walk.exe > $O/$n.log 2>&1 ); local e=$?; [ $e = 0 ] && white $O/$n.png > $O/$n.txt; echo "$n: exit $e, $(grep '^LOCAL subst' $O/$n.log | sort -u | wc -l) of $(grep -c '^<<<<' $D/$1) replaced, white $(cat $O/$n.txt 2>/dev/null)"; }
all() { for f in 60 200 600; do r $1 $2 $f; done; }
all 1-as-839d 250; m=$(cat $O/1-as-839d-view250-*.txt | sort -rn | head -1); awk -v m=$m 'BEGIN{exit !(m>55)}' || { echo "the first file shows no spots (highest $m): stopped"; exit 1; }
all 1-as-839d 0; for f in 14-lamp-by-patch 15-lamp-by-patch-wide; do all $f 0; all $f 250; done; echo "1, 14 and 15 done $(date +%T)"
m=$(cat $O/14-lamp-by-patch-view250-*.txt | sort -rn | head -1); n=$(cat $O/14-lamp-by-patch-view0-*.txt | sort -rn | head -1); awk -v m=$m -v n=$n 'BEGIN{exit !(m<=45 && n<=0.5)}' && { echo "14 is clean (view 250 at most $m, normal view $n): the other switches are skipped"; exit 0; }
for f in 2-no-payback 4-no-last-frame 6-no-cache-light 12-no-cache-direct 9-no-aimed-rays; do all $f 250; done; echo "telling ones done $(date +%T)"
for f in 3-no-own-level 5-no-limit 7-no-light-samples 8-no-highlight 10-no-emission 11-no-payback-no-last-frame 13-no-cache-indirect; do all $f 250; done
for f in 2-no-payback 3-no-own-level 4-no-last-frame 9-no-aimed-rays; do all $f 0; done; echo "diag done $(date +%T)"
