#!/usr/bin/env bash
# build-b.sh, inside build.sh, from slots/4 with both pull requests checked out: regression programs, probe, then the tests of the four crates
R=/d/pulsar-builds/results/gpufixes; G=/d/pulsar-builds/logs; I="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
just render-regress-build > $G/gpufixes-build-B.log 2>&1 && bash $R/keep.sh B-regress || { echo "regress build failed"; exit 1; }
cargo build --release --locked -p fog-examples --bin gpufix_probe $I > $G/gpufixes-probe-B.log 2>&1 && bash $R/keep.sh B-probe gpufix_probe.exe || { echo "probe build failed"; exit 1; }
T="-p helio-pass-postprocess -p helio-frame-api -p helio -p helio-pass-volumetric-fog"
cargo build --release --locked $T $I --lib > $G/gpufixes-tests-B.log 2>&1 && cargo test --release --locked $T $I --no-run >> $G/gpufixes-tests-B.log 2>&1 || { echo "test build failed"; grep -E "^error" -A8 $G/gpufixes-tests-B.log | head -40; exit 1; }
grep -E "Executable" $G/gpufixes-tests-B.log
O=/d/pulsar-builds/kept/gpufixes-B-tests; mkdir -p $O; grep Executable $G/gpufixes-tests-B.log | sed 's/.*(\(.*\))/\1/' | tr -d '\r' | while read e; do cp "$(cygpath "$e")" $O/; done; cp /d/pulsar-builds/target-4/release/*.dll $O/; ls $O | wc -l
