#!/usr/bin/env bash
# night3.sh, from slots/3: build the bench whose frames run back to back, show what the wait after each frame did to Sponza, then the eight timed blocks
J=/d/pulsar-builds/jobs/baseline; L=/d/pulsar-builds/locks; export LOCK_SINCE='2026-12-28 06:04:33'
bash $L/build.sh desktop bash $J/buildbench3.sh > /d/pulsar-builds/logs/build-bench-ahead.log 2>&1 || { echo "BUILD FAILED"; tail -n 30 /d/pulsar-builds/logs/build-bench-ahead.log; exit 1; }
echo "built"; bash $J/night2.sh "s1 vulkan 2560 1440"
V=D:/pulsar-builds/projects/voxel-reference-project; export "BASELINE_SET=gi.quality=pixels_16;gi.reflections=half"
BASELINE_AHEAD=0 bash $L/timing.sh desktop bash $L/gpu.sh desktop bash $J/bench.sh synced-sponza vulkan 2560 1440 $V scene/intel_sponza_bench.level 2>&1 | grep -v '^\[lock'
unset LOCK_SINCE  # the other blocks take their own place, so shorter jobs get in between
bash $J/night2.sh "s1 dx12 2560 1440" "s1 vulkan 3840 2160" "s1 dx12 3840 2160" "s2 dx12 3840 2160" "s2 vulkan 3840 2160" "s2 dx12 2560 1440" "s2 vulkan 2560 1440"
