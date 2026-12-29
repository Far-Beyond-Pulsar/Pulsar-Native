#!/usr/bin/env bash
# acceptance.sh: the four foliage tests on both APIs, one GPU turn. Through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; T="foliage_reaches_the_frame foliage_sways_in_the_global_wind_on_the_frame_clock a_portal_shows_the_foliage_of_the_far_side a_realtime_viewport_keeps_rendering_animated_content"
for b in vulkan dx12; do bash $S/run.sh after render_acceptance $b acceptance-$b run-acceptance-$b $T; done
