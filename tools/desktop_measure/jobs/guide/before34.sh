#!/usr/bin/env bash
# before34.sh: two more runs of 9ae2d59f in the bar; inside gpu.sh, DirectX 12: item 2, the bar's raw pictures (views 23 and 250, frame 600), two runs a side in turns; item 3, the lantern room 16 frames 40 apart from frame 200, three runs of after and of old in turns; item 4, the room from the path tracer (view 63, frame 4800)
B=/d/pulsar-builds; O=$B/results/guide; LD=$(cygpath "$(rustc --print target-libdir)"); FBX=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf; export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info WGPU_BACKEND=dx12
r() { # <side> <exe> <output> [ENV=..]
  local s=$1 x=$2 o=$O/$3; shift 3; grep -qs '^DONE$' $o.log && return; mkdir -p $(dirname $o); local t=$(date +%s); ( export "$@" HELIO_CAPTURE=$(cygpath -m $o.png); [ $x != interior_walk ] || export HELIO_REFERENCE_DUMP=$(cygpath -m $o); cd $B/kept/guide-$s; PATH="$PWD:$LD:$PATH" timeout -k 5 900 ./$x.exe > $o.log 2>&1 ); local e=$?; [ $e = 0 ] && echo DONE >> $o.log; echo "$s $(basename $o): exit $e, $(( $(date +%s)-t )) s"; }
W="HELIO_WALK_SCENE=$FBX HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 HELIO_CAPTURE_FRAME=600 HELIO_CAPTURE_FRAMES=1"; R="HELIO_WINDOW_WIDTH=1280 HELIO_WINDOW_HEIGHT=720"
for i in 3 4; do for m in 23 250; do r before interior_walk bar/before-$i/small-view$m $W HELIO_DEBUG_MODE=$m HELIO_WINDOW_WIDTH=960 HELIO_WINDOW_HEIGHT=540; done; done
