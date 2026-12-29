#!/usr/bin/env bash
# times.sh, inside timing.sh: A B B A with rays, then with shadow maps, 0, 1000 and 10000 people, 360 frames
B=/d/pulsar-builds; O=$B/results/crowd; LD=$(cygpath "$(rustc --print target-libdir)"); cd $B/slots/5/plugins/installed || exit 1; nvidia-smi --query-gpu=timestamp,clocks.sm,utilization.gpu --format=csv,noheader,nounits -lms 500 > $O/clock.csv & c=$!; trap "kill $c" EXIT
for m in rays maps; do nA=0; nB=0; for s in A B B A; do [ $s = A ] && { nA=$((nA+1)); n=$nA; } || { nB=$((nB+1)); n=$nB; }; o=$O/crowd-$m-$s-$n.txt; [ -e $o.ok ] && continue
  ( export CROWD_FRAMES_COUNTS=0,1000,10000 CROWD_FRAMES_FRAMES=360 PATH="$B/kept/crowdtime-$s:$LD:$PATH"; [ $m = rays ] || export CROWD_FRAMES_RAYS=0; timeout -k 5 1500 $B/kept/crowdtime-$s/crowd_frames.exe --ignored --nocapture > $o 2>&1 ); e=$?; [ $e = 0 ] && touch $o.ok; echo "$m $s $n: exit $e $(date +%T)"; done; done; echo "crowd times over"
