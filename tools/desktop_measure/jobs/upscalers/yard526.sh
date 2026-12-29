#!/usr/bin/env bash
# yard526.sh, slot 2: vehicle_yard of tsr526.sh three times more with the same program: in its first run nothing was drawn any more from the pan at "quality" on. Does it happen again? The last with the engine's info log. No timing.
B=/d/pulsar-builds; O=$B/results/tsr526; cd $B/slots/2 || exit 1; export B O; export K=$B/kept/tsr526
again() { local i o; export WGPU_BACKEND=vulkan CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/2/plugins/installed PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" UPSCALER_BENCH_WIDTH=1920 UPSCALER_BENCH_HEIGHT=1080; unset UPSCALER_BENCH_VENDORS UPSCALER_BENCH_REQUIRED; cd $B/slots/2/plugins/installed
  for i in 2 3 4; do o=$O/vehicle_yard-$i; mkdir -p $o; [ $i = 4 ] && export RUST_LOG=info; PULSAR_BENCH_PROJECT=D:/pulsar-builds/projects/tsr526/vehicle_yard PULSAR_BENCH_OUT=$(cygpath -m $o) timeout -k 5 600 $K/upscaler_bench.exe --ignored --nocapture > $o/log.txt 2>&1; echo "yard $i: exit $? $(date +%T)"; grep -aE '^(tsr)|test result' $o/log.txt | cut -c1-200; done; }
export -f again; bash $B/locks/gpu.sh upscaler-yard-again bash -c again 2>&1 | grep -v '^\[lock'; echo "yard again done $(date +%T)"
