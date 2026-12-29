#!/usr/bin/env bash
# probe.sh <A|B> <run>: inside gpu.sh, from slots/4: every picture sequence of the kept probe -> results/gpufixes/<run>/<case>/
K=/d/pulsar-builds/kept/gpufixes-$1-probe; O=/d/pulsar-builds/results/gpufixes/$2; mkdir -p $O
export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" HELIO_SHADER_HOT_RELOAD=0
go() { n=$1; shift; mkdir -p $O/$n; env OUT="$(cygpath -m $O/$n)" "$@" timeout 240 "$K/gpufix_probe.exe" > $O/$n/log.txt 2>&1; echo "$n: exit $? $(grep -c '^\[change\]' $O/$n/log.txt) frames"; }
for b in ${BACKENDS:-vulkan dx12}; do export WGPU_BACKEND=$b
  for q in 0 1; do go fog-$b-q$q MODE=fog QUALITY=$q LIGHTS=256 FRAMES=60 SAVE=59; done
  go fog-$b-many MODE=fog QUALITY=1 LIGHTS=2048 RANGE=2 FRAMES=60 SAVE=59
done
export WGPU_BACKEND=${MAIN:-vulkan}
go jitter-still MODE=jitter TSR=quality FRAMES=420 SAVE=195-205,395-405
go jitter-move MODE=jitter TSR=quality SPEED=0.5 FRAMES=420 SAVE=195-205,395-405
for s in 5 30 60; do go motion-$s MODE=motion TSR=quality SPEED=$s FRAMES=40 SAVE=20-32; done
go motion-60-blur MODE=motion TSR=quality SPEED=60 BLUR=0.5 FRAMES=40 SAVE=20-32
for l in off none built; do for h in 0 60 180; do go hue-$l-$h MODE=hue LUT=$l HUE=$h FRAMES=30 SAVE=29; done; done
