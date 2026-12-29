#!/usr/bin/env bash
# night4.sh, from slots/3: what is left of night3.sh (the synced Sponza and seven blocks), once the P, H and W runs are over
J=/d/pulsar-builds/jobs/baseline; L=/d/pulsar-builds/locks
until [ -e /d/pulsar-builds/logs/phw-runs.done ]; do sleep 30; done
V=D:/pulsar-builds/projects/voxel-reference-project; export "BASELINE_SET=gi.quality=pixels_16;gi.reflections=half"
BASELINE_AHEAD=0 bash $L/timing.sh desktop bash $L/gpu.sh desktop bash $J/bench.sh synced-sponza vulkan 2560 1440 $V scene/intel_sponza_bench.level 2>&1 | grep -v '^\[lock'
bash $J/night2.sh "s1 dx12 2560 1440" "s1 vulkan 3840 2160" "s1 dx12 3840 2160" "s2 dx12 3840 2160" "s2 vulkan 3840 2160" "s2 dx12 2560 1440" "s2 vulkan 2560 1440"
