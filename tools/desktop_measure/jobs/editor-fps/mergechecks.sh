#!/usr/bin/env bash
# mergechecks.sh, from slots/2: what decides PR 2627's merge: the window test with Play on both APIs, then plain Sponza on Vulkan A B B A. In my own earlier places in the line.
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/2; mkdir -p $J/windowtest
for a in dx12 vulkan; do v=; [ $a = dx12 ] || v=1; LOCK_SINCE='2026-12-28 02:22:14' JOB_PLAY=1 JOB_VULKAN=$v JOB_RT=1 JOB_DARK=1 JOB_KEPT=B JOB_TAG=B-window-$a JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh editor-fps bash $J/runref.sh window > $J/windowtest/B-$a.log 2>&1; echo "window $a: exit $?"; done
x=plain-vulkan-front; LOCK_SINCE='2026-12-28 03:45:13' bash $L/timing.sh editor-fps bash $J/pacerun.sh A-$x-1 B-$x-1 B-$x-2 A-$x-2 > $J/ab-plain-vulkan.log 2>&1; echo "plain vulkan: exit $?"; grep -E 'exit [0-9]|Parsec connected' $J/ab-plain-vulkan.log | cut -c1-700
