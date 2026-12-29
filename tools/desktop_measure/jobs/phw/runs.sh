#!/usr/bin/env bash
# runs.sh, from slots/2: P H W W H P on the planet (DirectX 12, Vulkan) and lit Sponza (DirectX 12), then six Vulkan starts of W in turns with P, Play twice on P, 15 minutes per API on P
B=/d/pulsar-builds; J=$B/jobs/editor-fps; L=$B/locks; cd $B/slots/2
for x in planet-dx12 planet-vulkan lit-dx12; do o=$J/phw-$x.log; bash $L/timing.sh phw bash $J/pacerun.sh P-$x-front-1 H-$x-front-1 W-$x-front-1 W-$x-front-2 H-$x-front-2 P-$x-front-2 > $o 2>&1; echo "== $x: exit $?"; grep -E 'exit [0-9]|Parsec connected|NOT QUIET|interruptions' $o | cut -c1-600; done
for i in 1 2 3 4 5 6; do [ $((i%2)) = 1 ] && o="W P" || o="P W"; for k in $o; do [ -e $J/starts/$k-plain-$i.done ] || { bash $L/gpu.sh phw bash $J/startrun.sh $k plain $i 2>&1 | grep -v '^\[lock'; touch $J/starts/$k-plain-$i.done; }; done; done
t=P-playback-dx12; JOB_VULKAN= JOB_RT=1 JOB_DARK=1 JOB_KEPT=P JOB_TAG=$t JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh phw bash $J/runref.sh playback > $J/windowtest/$t.log 2>&1; echo "playback P: exit $?"; grep -E 'PLAYBACK|CLOS|Error|FAILED' $J/windowtest/$t.log | cut -c1-600
for a in dx12 vulkan; do bash $L/gpu.sh phw bash $J/safety.sh $a P > $J/safety/P-$a.out 2>&1; echo "safety $a: exit $?"; grep -E ' SAFETY |EDITOR GONE' $J/safety/P-$a.out | cut -c1-900; done
