#!/usr/bin/env bash
# run.sh, inside gpu.sh: the two tests of 3033 once each on DirectX 12, as cargo test runs them
B=/d/pulsar-builds; K=$B/kept/audit; O=$B/results/audit; cd $B/slots/5/plugins/installed || exit 1; [ "$(git rev-parse HEAD)" = "$(cat $K/commit.txt)" ] || { echo "slot 5 moved"; exit 1; }
export HELIO_SHADER_HOT_RELOAD=0 WGPU_BACKEND=dx12 RUST_LOG=error CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/5/plugins/installed PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"
for t in impostor_acceptance virtual_geometry_acceptance; do s=$(date +%s); mkdir -p $O/pictures-$t; timeout -k 5 1500 $K/$t.exe --nocapture > $O/dx12-$t.log 2>&1; echo "$t: exit $?, $(( $(date +%s)-s )) s, $(grep -a '^test result' $O/dx12-$t.log)"; grep -aE "panicked" -A2 $O/dx12-$t.log | cut -c1-300; grep -aE '\.\.\. FAILED' $O/dx12-$t.log; done; echo "audit run over $(date +%T)"
