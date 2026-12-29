#!/usr/bin/env bash
# pics.sh <bounce|bar|awning|cathedral> [side...], inside gpu.sh: the bright dots pictures. Sides: main branch. DirectX 12 (its compiler is linked in), ray queries on. A finished run is not repeated.
B=/d/pulsar-builds; O=$B/results/dots; LD=$(cygpath "$(rustc --print target-libdir)"); FBX=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf; what=$1; shift; [ $# -gt 0 ] || set -- main branch
export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info HELIO_CAPTURE_TIMINGS=1 WGPU_BACKEND=${API:-dx12} HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260
r() { # <side> <exe> <output> <frame> <frames> [ENV=..]
  local s=$1 x=$2 o=$O/$what-$WGPU_BACKEND/$1/$3 f=$4 n=$5; shift 5; [ -e $o.log ] && grep -q '^DONE$' $o.log && return; mkdir -p $(dirname $o); local t=$(date +%s)
  ( export "$@" HELIO_CAPTURE=$(cygpath -m $o.png) HELIO_CAPTURE_FRAME=$f HELIO_CAPTURE_FRAMES=$n; case " $* " in *" DUMP=1 "*) export HELIO_REFERENCE_DUMP=$(cygpath -m $o);; esac
    cd $B/kept/dots-$s; PATH="$PWD:$LD:$PATH" timeout -k 5 600 ./$x.exe > $o.log 2>&1 ); local e=$?; [ $e = 0 ] && echo DONE >> $o.log; echo "$what $s $(basename $o): exit $e, $(( $(date +%s)-t )) s"; }
walk() { local s=$1 at=$2; local A="HELIO_WALK_SCENE=$FBX HELIO_WALK_AT=$at"
  r $s interior_walk moving 190 10 $A HELIO_STOP_AT=240; r $s interior_walk stop 241 10 $A HELIO_STOP_AT=240; r $s interior_walk settled 600 1 $A HELIO_STOP_AT=240
  r $s interior_walk moving-view23 190 10 $A HELIO_STOP_AT=240 HELIO_DEBUG_MODE=23; r $s interior_walk settled-view23 600 1 $A HELIO_STOP_AT=240 HELIO_DEBUG_MODE=23; }
for s; do case $what in
bounce) K=$B/kept/dots-$s-tests; [ $s = main ] && n=3 || n=2; for a in dx12 vulkan; do o=$O/bounce/$s-$a.log; mkdir -p $O/bounce; ( cd $B/slots/$n/plugins/installed; export WGPU_BACKEND=$a CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/$n/plugins/installed PATH="$K:$LD:$PATH"
    timeout -k 5 600 $K/ray_tier_acceptance.exe gi_bounce --nocapture > $o 2>&1 ); echo "bounce $s $a: exit $? $(grep -aE '^bounce before|^test result|SKIPPED' $o | tr '\n' ' ')"; done;;
bar) walk $s -5.5,0.4,12.6,152; A="HELIO_WALK_SCENE=$FBX HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 DUMP=1"
  for m in 23 250; do r $s interior_walk raw-view$m 600 1 $A HELIO_DEBUG_MODE=$m; r $s interior_walk small-view$m 600 1 $A HELIO_DEBUG_MODE=$m HELIO_WINDOW_WIDTH=960 HELIO_WINDOW_HEIGHT=540; done;;
awning) walk $s -7,0.1,17,156;;
burst) A="HELIO_WALK_SCENE=$FBX HELIO_WALK_AT=-5.5,0.4,12.6,152"; r $s interior_walk stand-lit 600 1 $A HELIO_STAND_AT=240; r $s interior_walk stand-lit-dump 600 1 $A HELIO_STAND_AT=240 DUMP=1
  r $s interior_walk stand-view250 600 1 $A HELIO_STAND_AT=240 HELIO_DEBUG_MODE=250; r $s interior_walk stop-view250 600 1 $A HELIO_STOP_AT=240 HELIO_DEBUG_MODE=250; r $s interior_walk stop-view250-early 300 1 $A HELIO_STOP_AT=240 HELIO_DEBUG_MODE=250; r $s interior_walk again-view250 600 1 $A HELIO_STAND_AT=240 HELIO_DEBUG_MODE=250 DUMP=1;;
cathedral) for m in 23 250; do r $s indoor_cathedral_gi view$m 600 1 HELIO_STILL=1 DUMP=1 HELIO_DEBUG_MODE=$m; done; r $s indoor_cathedral_gi normal 600 1 HELIO_STILL=1;;
esac; done
