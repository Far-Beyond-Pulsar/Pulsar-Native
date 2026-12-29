#!/usr/bin/env bash
# again.sh, from slots/2, after runs.sh: the pace runs that stopped because somebody used the PC (the window is never pulled in front of a person), each in its own quiet place, up to 12 rounds, in the order P H W W H P
B=/d/pulsar-builds; J=$B/jobs/editor-fps; cd $B/slots/2
for n in $(seq 12); do left=0; for x in planet-dx12 planet-vulkan lit-dx12; do for t in P-$x-front-1 H-$x-front-1 W-$x-front-1 W-$x-front-2 H-$x-front-2 P-$x-front-2; do [ -e $J/pace/$t.done ] && continue
  LOCK_SINCE='2026-12-28 12:12:42' bash $B/locks/timing.sh phw bash $J/pacerun.sh $t 2>&1 | grep -E 'exit [0-9]|Parsec connected' | cut -c1-600; [ -e $J/pace/$t.done ] || left=$((left+1)); done; done; echo "round $n: $left left $(date +%T)"; [ $left = 0 ] && break; sleep 300; done
