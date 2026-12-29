#!/usr/bin/env bash
# levels.sh <round> <vulkan|dx12> <width> <height>, inside timing.sh, from slots/3: main's levels one after the other, each its own GPU turn: time per pass still and moving, memory, a picture
J=/d/pulsar-builds/jobs/baseline; L=/d/pulsar-builds/locks; R=$1 A=$2 W=$3 H=$4; V=D:/pulsar-builds/projects/voxel-reference-project; Y=D:/pulsar-builds/projects/voxel_planet
# the _bench copies: sun 10 instead of 2, Sponza and ivy lit from the trees level's direction and seen from the view stored in the level; GI as the engine's defaults, over the project's "probes"
export "BASELINE_SET=gi.quality=pixels_16;gi.reflections=half"
b() { bash $L/gpu.sh desktop bash $J/bench.sh "$R-$1" $A $W $H "$2" "$3" "$4" 2>&1 | grep -v '^\[lock'; }
b sponza $V scene/intel_sponza_bench.level
b curtains $V scene/intel_sponza_curtains_bench.level -2.7,1.7,-2.45,0.0,0.0
b ivy $V scene/intel_sponza_ivy_bench.level
b trees $V scene/intel_sponza_trees_bench.level
b zeroday $V scene/zeroday.level
b jungle $V scene/intel_jungle_ruins_bench.level
b planet $Y scene/default.level
