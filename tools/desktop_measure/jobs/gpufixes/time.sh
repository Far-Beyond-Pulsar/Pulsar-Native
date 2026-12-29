#!/usr/bin/env bash
# time.sh, inside timing.sh and gpu.sh, from slots/4: fog timing, high quality, 1920x1080, pipelined; order A B B A for each API and light count
O=/d/pulsar-builds/results/gpufixes/timing; mkdir -p $O; export HELIO_SHADER_HOT_RELOAD=0; P0="$(cygpath "$(rustc --print target-libdir)"):$PATH"
nvidia-smi --query-gpu=clocks.gr,clocks.mem,temperature.gpu,power.draw,utilization.gpu --format=csv,noheader -lms 500 > $O/gpu-$(date +%H%M%S).csv & S=$!; trap "kill $S" EXIT
for b in ${BACKENDS:-vulkan dx12}; do for n in ${LIGHTS_LIST:-1024 4096}; do i=0; for s in A B B A; do i=$((i+1)); K=/d/pulsar-builds/kept/gpufixes-$s-probe; f=$O/$b-$n-$i$s.txt
  PATH="$K:$P0" WGPU_BACKEND=$b MODE=fogtime QUALITY=1 LIGHTS=$n RANGE=2 W=1920 H=1080 WARM=300 FRAMES=1500 OUT="$(cygpath -m $O)" timeout 45 "$K/gpufix_probe.exe" > $f 2>&1; echo "$b $n $i$s exit $? $(grep -E '^\[run\]' $f) $(grep -E '^\[time\] (gpufix|VolumetricFogPass|__graph_frame)' $f | cut -d'|' -f1,2 | tr '\n' ' ')"; done; done; done
