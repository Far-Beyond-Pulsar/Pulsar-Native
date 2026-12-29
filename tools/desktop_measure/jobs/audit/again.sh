#!/usr/bin/env bash
# again.sh, inside gpu.sh: the failed test of 3033 by itself, three times on 3033 and twice on main efcfe2ee5 (tests-main), DirectX 12. Slot 3's checkout is the working folder, as slot 5 has moved on.
B=/d/pulsar-builds; O=$B/results/audit; cd $B/slots/3/plugins/installed || exit 1; LD=$(cygpath "$(rustc --print target-libdir)")
export HELIO_SHADER_HOT_RELOAD=0 WGPU_BACKEND=dx12 RUST_LOG=error CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/3/plugins/installed
for q in "audit 1" "tests-main 1" "audit 2" "tests-main 2" "audit 3"; do set -- $q; o=$O/alone-$1-$2.log; ( PATH="$B/kept/$1:$LD:$PATH" timeout -k 5 400 $B/kept/$1/virtual_geometry_acceptance.exe the_full_classic_geometry_leaves_the_gpu_and_comes_back --exact --nocapture > $o 2>&1 ); echo "$1 $2: exit $?, $(grep -a '^test result' $o)"; grep -a panicked -A3 $o | cut -c1-200; done; echo "again over $(date +%T)"
