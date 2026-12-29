#!/usr/bin/env bash
# dark.sh, inside gpu.sh, from slots/3: is the shade black because of the project's settings or because of main? The project asks for GI's probes; pixels_16 is the engine's default. Views: 23 GI's bounced light, 63 the path tracer's bounced light, 62 the path tracer's full light.
J=/d/pulsar-builds/jobs/baseline; P=D:/pulsar-builds/projects/voxel-reference-project; export BASELINE_QUALITY=native
BASELINE_VIEWS=23,63,62 bash $J/bench.sh dark-jungle-probes vulkan 1280 720 $P scene/intel_jungle_ruins.level
BASELINE_SET=gi.quality=pixels_16 BASELINE_VIEWS=23 bash $J/bench.sh dark-jungle-pixels vulkan 1280 720 $P scene/intel_jungle_ruins.level
BASELINE_VIEWS=23,63,62 bash $J/bench.sh dark-sponza-probes vulkan 1280 720 $P scene/intel_sponza.level 2.3986,1.7,-0.4,1.571,0.0128
BASELINE_SET=gi.quality=pixels_16 BASELINE_VIEWS=23 bash $J/bench.sh dark-sponza-pixels vulkan 1280 720 $P scene/intel_sponza.level 2.3986,1.7,-0.4,1.571,0.0128
