#!/usr/bin/env bash
# alone.sh: the wake and the lake test again, each by itself, on both APIs, then the canal on DX12 three times new and three times
# old, and once more new on Vulkan. Through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; export RUN_LIMIT=900
one() { bash $S/run.sh $1 fluids_render $2 alone/$3-$1-$2-$4 run-alone-$3-$1-$2-$4 $5; }
for api in vulkan dx12; do
  one after $api wake 1 a_boat_leaves_a_wake_on_the_sea; one after $api lake 1 a_lake_runs_out_where_its_shore_goes; done
for n in 1 2 3; do for v in after before; do one $v dx12 canal $n a_canal_is_dry_until_it_reaches_the_sea; done; done
one after vulkan canal 1 a_canal_is_dry_until_it_reaches_the_sea
for n in 1 2 3; do bash $S/run.sh after render_acceptance dx12 alone/idle-$n run-alone-idle-after-dx12-$n a_realtime_viewport_keeps_rendering_animated_content; done
