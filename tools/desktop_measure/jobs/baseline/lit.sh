#!/usr/bin/env bash
# lit.sh, inside gpu.sh, from slots/3: the _bench levels (sun 10 as the other levels have it, Sponza's and ivy's sun turned as in the trees level), GI's defaults, against the path tracer (62 full, 63 bounced) and GI's bounced light (23)
J=/d/pulsar-builds/jobs/baseline; P=D:/pulsar-builds/projects/voxel-reference-project; export BASELINE_QUALITY=native "BASELINE_SET=gi.quality=pixels_16;gi.reflections=half" BASELINE_VIEW_FRAMES=1500
l() { BASELINE_VIEWS=$4 bash $J/bench.sh lit-$1 vulkan 1280 720 $P scene/$2_bench.level $3 | cut -c1-60; }
l sponza intel_sponza "" 23,63,62; l ivy intel_sponza_ivy "" ""; l trees intel_sponza_trees "" ""; l curtains intel_sponza_curtains -2.7,1.7,-2.45,0.0,0.0 ""; l jungle intel_jungle_ruins "" 62
