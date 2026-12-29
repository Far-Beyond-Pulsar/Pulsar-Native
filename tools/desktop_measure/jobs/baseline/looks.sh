#!/usr/bin/env bash
# looks.sh, inside gpu.sh, from slots/3: views of Sponza and ivy that the sun lights, with GI's defaults
J=/d/pulsar-builds/jobs/baseline; P=D:/pulsar-builds/projects/voxel-reference-project; export BASELINE_QUALITY=native "BASELINE_SET=gi.quality=pixels_16;gi.reflections=half"
l() { bash $J/bench.sh look-$1 vulkan 1280 720 $P scene/$2.level $3 | cut -c1-60; }
l s-open intel_sponza -8.0,7.0,-0.4,1.571,0.0; l s-stored intel_sponza -8.80743,1.592219,-0.858258,1.757397,0.195558; l s-gallery intel_sponza -7.0,7.0,4.6,1.2,-0.2; l s-floor intel_sponza -3.0,3.2,0.0,1.571,-0.6
l i-open intel_sponza_ivy -8.0,7.0,-0.4,1.571,-0.2; l i-low intel_sponza_ivy -8.0,3.5,-0.4,1.571,0.35; l s-trees-view intel_sponza ""; l i-default intel_sponza_ivy ""
