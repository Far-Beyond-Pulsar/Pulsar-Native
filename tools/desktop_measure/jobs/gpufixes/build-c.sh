#!/usr/bin/env bash
# build-c.sh, inside build.sh, from slots/4: "after" with an env switch for the old jitter count
R=/d/pulsar-builds/results/gpufixes; G=/d/pulsar-builds/logs; I="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
just render-regress-build > $G/gpufixes-build-C.log 2>&1 && bash $R/keep.sh C-regress || { echo "regress build failed"; tail -20 $G/gpufixes-build-C.log; exit 1; }
cargo build --release --locked -p fog-examples --bin gpufix_probe $I > $G/gpufixes-probe-C.log 2>&1 && bash $R/keep.sh C-probe gpufix_probe.exe || { echo "probe build failed"; tail -20 $G/gpufixes-probe-C.log; exit 1; }
