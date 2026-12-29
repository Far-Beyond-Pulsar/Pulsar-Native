#!/usr/bin/env bash
# part23.sh, from slot 5: frame times of the bar and the cathedral in turns (before after after before) on both APIs, then the three regression cases of both builds
. /d/pulsar-builds/jobs/bounced/env.sh; cd $B/slots/5 || exit 1; P=$(date '+%F %T')
env0() { export LD=$(cygpath "$(rustc --print target-libdir)") P0=$PATH RUST_LOG=info HELIO_SHADER_HOT_RELOAD=0; }
use() { export PATH="$B/kept/bounced-$1:$LD:$P0"; }
times() { env0; local a w i s o x T=$O/times; mkdir -p $T; export HELIO_CAPTURE_TIMINGS=1 HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260 HELIO_CAPTURE_FRAME=600 HELIO_CAPTURE_FRAMES=1
  nvidia-smi --query-gpu=timestamp,clocks.sm,utilization.gpu,power.draw --format=csv,noheader,nounits -lms 500 > $T/clock.csv & local c=$!
  for a in dx12 vulkan; do for w in bar cathedral; do i=0; for s in before after after before; do i=$((i+1)); o=$T/$a-$w-$i-$s; grep -qs '^DONE$' $o.log && continue
    ( use $s; x=interior_walk; [ $w = bar ] && export HELIO_WALK_SCENE=$BI HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 || { x=indoor_cathedral_gi; export HELIO_STILL=1; }; export WGPU_BACKEND=$a HELIO_CAPTURE=$(cygpath -m $o.png); cd $B/kept/bounced-$s; timeout -k 5 300 ./$x.exe > $o.log 2>&1 ) && echo DONE >> $o.log || echo "$a $w $i $s failed"; done; done; done; kill $c; python -I $J/timesreport.py | tee $O/times.txt; }
regress() { env0; local s; for s in before after; do ( use $s; K=$B/kept/bounced-$s; mkdir -p $O/regress/$s; timeout -k 5 3600 $K/render_regress.exe run gi_lamp_room gi_cathedral_default gi_outdoor_default --exe-dir $(cygpath -m $K) --keep-frames --out $(cygpath -m $O/regress/$s/out) > $O/regress/$s/log.txt 2>&1; echo "regress $s: exit $? $(date +%T)"; grep -E '^\|' $O/regress/$s/out/report.md | cut -c1-220 | head -40 ); done; }
export -f env0 use times regress; LOCK_SINCE=$P bash $B/locks/timing.sh bounced-light-three-scenes bash $B/locks/gpu.sh bounced-light-three-scenes bash -c times 2>&1 | grep -v '^\[lock'; LOCK_SINCE=$P bash $B/locks/gpu.sh bounced-light-three-scenes bash -c regress 2>&1 | grep -v '^\[lock'; echo "bounced times done $(date +%T)"
