#!/usr/bin/env bash
# impostor-view.sh, inside gpu.sh, from slots/3: the impostor debug view that fails on DirectX 12 only, with its pictures, both APIs
B=/d/pulsar-builds; T=$B/kept/tests-main; cd $B/slots/3/plugins/installed
export PATH="$T:$(cygpath "$(rustc --print target-libdir)"):$PATH" CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/3/plugins/installed RUST_LOG=error
for a in dx12 vulkan; do O=$B/results/baseline-efcfe2ee5/impostor-view/$a; mkdir -p $O; WGPU_BACKEND=$a RENDER_ACCEPTANCE_DUMP_DIR=$(cygpath -m $O) timeout -k 5 300 $T/impostor_acceptance.exe every_impostor_debug_view_paints_the_mesh --exact --nocapture > $O/log.txt 2>&1; echo "$a: exit $? $(grep -a Transmission $O/log.txt | head -1)"; ls $O | wc -l; done
