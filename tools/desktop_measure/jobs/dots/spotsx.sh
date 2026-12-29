#!/usr/bin/env bash
# spotsx.sh, inside gpu.sh: which commit brought the white spots: the bar's normal view on db33f7004 (before 839d72987), and the reflections alone (view 31) on it and on main
B=/d/pulsar-builds; LD=$(cygpath "$(rustc --print target-libdir)")
export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info WGPU_BACKEND=dx12 HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260 HELIO_WALK_SCENE=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 HELIO_CAPTURE_FRAMES=1
r() { K=$B/kept/$1; O=$B/results/dots/spots-$(head -c 9 $K/commit.txt); mkdir -p $O; ( [ $3 = 0 ] || export HELIO_DEBUG_MODE=$3; export HELIO_CAPTURE=$(cygpath -m $O/$2.png) HELIO_CAPTURE_FRAME=$4; cd $K; PATH="$PWD:$LD:$PATH" timeout -k 5 600 ./interior_walk.exe > $O/$2.log 2>&1 ); e=$?
  echo "$(head -c 9 $K/commit.txt) $2: exit $e, at 250 or over $(python - "$(cygpath -m $O/$2.png)" <<'P'
import sys; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
w,h,c,R=read(sys.argv[1]); print(f'{1e4*sum(sum(v>=250 for v in r[1::c]) for r in R)/(w*h):.1f}')
P
) per 10,000"; }
D=dots-branch-db33f7004; for f in 60 200 600; do r $D normal-$f 0 $f; done; r $D view250-600 250 600; r $D normal-600-view31 31 600; r dots-main normal-600-view31 31 600
