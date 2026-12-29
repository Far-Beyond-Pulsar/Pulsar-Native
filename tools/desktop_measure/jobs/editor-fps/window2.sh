#!/usr/bin/env bash
# window2.sh, from slots/2: the window test, Play without a library to build
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/2; mkdir -p $J/windowtest/second; cp -n $J/windowtest/*.log $J/windowtest/second/
for a in dx12 vulkan; do v=; [ $a = dx12 ] || v=1; LOCK_SINCE='2026-12-28 03:45:13' JOB_PLAY=1 JOB_VULKAN=$v JOB_RT=1 JOB_DARK=1 JOB_KEPT=B JOB_TAG=B-window-$a JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh editor-fps bash $J/runref.sh window > $J/windowtest/B-$a.log 2>&1; echo "window $a: exit $?"; done
