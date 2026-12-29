#!/usr/bin/env bash
# times.sh: inside timing.sh. Bistro's bar and the cathedral, main and branch in turns, three pairs on each API. 2240x1260, camera still (bar: stands from frame 0; cathedral: lights still), means over the frames after warm-up. No dump, no debug view.
B=/d/pulsar-builds; L=$B/locks; T=$B/results/dots/times-$(head -c 9 $B/kept/dots-branch/commit.txt); mkdir -p $T; LD=$(cygpath "$(rustc --print target-libdir)"); FBX=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf
export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info HELIO_CAPTURE_TIMINGS=1 HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260 HELIO_CAPTURE_FRAME=600 HELIO_CAPTURE_FRAMES=1 LD B
one() { o=$T/$WGPU_BACKEND/$2-$1-$3; mkdir -p $T/$WGPU_BACKEND; grep -qs '^DONE$' $o.log && return; case $2 in bar) x=interior_walk; export HELIO_WALK_SCENE=$FBX HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240;; *) x=indoor_cathedral_gi; export HELIO_STILL=1;; esac
  export HELIO_CAPTURE=$(cygpath -m $o.png) K=$B/kept/dots-$1 X=$x o; bash $L/gpu.sh dots bash -c 'cd $K; PATH="$PWD:$LD:$PATH" timeout -k 5 300 ./$X.exe > $o.log 2>&1' && echo DONE >> $o.log; echo "$WGPU_BACKEND $2 $1 $3 $(tail -1 $o.log) $(date +%T)"; }
nvidia-smi --query-gpu=timestamp,clocks.sm,utilization.gpu,power.draw --format=csv,noheader,nounits -lms 500 > $T/clock.csv & c=$!; trap "kill $c" EXIT
for i in 1 2 3; do for a in dx12 vulkan; do export WGPU_BACKEND=$a; [ $((i%2)) = 1 ] && s="main branch" || s="branch main"; for w in bar cathedral; do for k in $s; do ( one $k $w $i ); done; done; done; done; echo "times done"
