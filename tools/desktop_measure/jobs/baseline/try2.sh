#!/usr/bin/env bash
# try2.sh, inside gpu.sh, from slots/3: Sponza small, with time running and stopped: is the picture dark because time stands still?
J=/d/pulsar-builds/jobs/baseline; P=D:/pulsar-builds/projects/voxel-reference-project; export BASELINE_QUALITY=native
bash $J/bench.sh try2 vulkan 1280 720 $P scene/intel_sponza.level; BASELINE_PAUSED=1 bash $J/bench.sh try2paused vulkan 1280 720 $P scene/intel_sponza.level
