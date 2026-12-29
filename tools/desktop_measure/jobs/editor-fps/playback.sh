#!/usr/bin/env bash
# playback.sh, from slots/2: Play and Stop on DirectX 12, PR 2627 and main, until the level's viewport draws again
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/2
for k in B A; do LOCK_SINCE='2026-12-28 03:45:13' JOB_VULKAN= JOB_RT=1 JOB_DARK=1 JOB_KEPT=$k JOB_TAG=$k-playback-dx12 JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh editor-fps bash $J/runref.sh playback > $J/windowtest/$k-playback-dx12.log 2>&1; echo "playback $k: exit $?"; grep -E 'PLAYBACK|before|then|CLOS|Error|FAILED' $J/windowtest/$k-playback-dx12.log | cut -c1-420; done
