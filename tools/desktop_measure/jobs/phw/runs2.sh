#!/usr/bin/env bash
# runs2.sh, from slots/2, instead of the end of runs.sh: Play twice on W for each API, then the repeats of the pace runs go (again.sh waits for the marker), then 15 minutes for each API on W. H gets its 15 minutes only if W shows an error, a leak or a lost device.
B=/d/pulsar-builds; J=$B/jobs/editor-fps; L=$B/locks; cd $B/slots/2; export LOCK_SINCE='2026-12-28 12:12:42'
for a in dx12 vulkan; do t=W-playback-$a; v=; [ $a = dx12 ] || v=1
  JOB_VULKAN=$v JOB_RT=1 JOB_DARK=1 JOB_KEPT=W JOB_TAG=$t JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh phw bash $J/runref.sh playback > $J/windowtest/$t.log 2>&1; echo "playback W $a: exit $?"; grep -E 'PLAYBACK|CLOS|Error|FAILED' $J/windowtest/$t.log | cut -c1-900; done
touch $B/logs/phw-runs.done
until grep -qE '^round ([0-9]+: 0 left|12:)' "$1"; do sleep 30; done; echo "repeats are over $(date +%T)"
for a in dx12 vulkan; do bash $L/gpu.sh phw bash $J/safety.sh $a W > $J/safety/W-$a.out 2>&1; echo "safety W $a: exit $?"; grep -E ' SAFETY |EDITOR GONE' $J/safety/W-$a.out | cut -c1-900; done
