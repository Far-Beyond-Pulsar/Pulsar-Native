#!/usr/bin/env bash
# run-c.sh, inside gpu.sh, from slots/4: "after" with the old jitter count: the TSR sequences and lights_moving
export GPUFIX_OLD_JITTER=1 WGPU_BACKEND=vulkan HELIO_SHADER_HOT_RELOAD=0; R=/d/pulsar-builds/results/gpufixes; K=/d/pulsar-builds/kept/gpufixes-C-probe; O=$R/C1; mkdir -p $O
P0=$PATH; export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"
go() { n=$1; shift; mkdir -p $O/$n; env OUT="$(cygpath -m $O/$n)" "$@" timeout 240 "$K/gpufix_probe.exe" > $O/$n/log.txt 2>&1; echo "$n: exit $? $(grep -c '^\[change\]' $O/$n/log.txt) frames"; }
go jitter-still MODE=jitter TSR=quality FRAMES=420 SAVE=195-205,395-405
go jitter-move MODE=jitter TSR=quality SPEED=0.5 FRAMES=420 SAVE=195-205,395-405
for s in 5 30 60; do go motion-$s MODE=motion TSR=quality SPEED=$s FRAMES=40 SAVE=20-32; done
go motion-60-blur MODE=motion TSR=quality SPEED=60 BLUR=0.5 FRAMES=40 SAVE=20-32
[ -n "$PROBE_ONLY" ] || export PATH=$P0; [ -n "$PROBE_ONLY" ] || bash $R/regress.sh C-regress C1 lights_moving voxel_craft_pose0_analytic voxel_craft_pose0_direct voxel_editor_planet | tail -4
