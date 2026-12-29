#!/usr/bin/env bash
# yard-idle.sh, slot 2: vehicle_yard once more with PULSAR_VOXEL_ACTIVITY=1, which prints once a second why the renderer draws: does it think the view is idle when the pictures stop? No timing.
B=/d/pulsar-builds; O=$B/results/tsr526; cd $B/slots/2 || exit 1; export B O; export K=$B/kept/tsr526
again() { local o=$O/vehicle_yard-idle; export WGPU_BACKEND=vulkan CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/2/plugins/installed PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" UPSCALER_BENCH_WIDTH=1920 UPSCALER_BENCH_HEIGHT=1080 RUST_LOG=info PULSAR_VOXEL_ACTIVITY=1; unset UPSCALER_BENCH_VENDORS UPSCALER_BENCH_REQUIRED; cd $B/slots/2/plugins/installed; mkdir -p $o
  PULSAR_BENCH_PROJECT=D:/pulsar-builds/projects/tsr526/vehicle_yard PULSAR_BENCH_OUT=$(cygpath -m $o) timeout -k 5 600 $K/upscaler_bench.exe --ignored --nocapture > $o/log.txt 2>&1; echo "yard idle: exit $? $(date +%T)"; }
export -f again; bash $B/locks/gpu.sh upscaler-yard-why-it-stops bash -c again 2>&1 | grep -v '^\[lock'; echo "yard idle done"
