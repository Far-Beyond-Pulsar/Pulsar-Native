#!/usr/bin/env bash
# accept-build.sh, inside build.sh, from slots/4 at the tests' commit with the pinned submodules: the three acceptance tests, built as the baseline's
G=/d/pulsar-builds/logs/gpufixes-accept2.log; I="-p installed_plugins -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack"; F=scenedb_impl/gpu; T=/d/pulsar-builds/target-4/release; K=/d/pulsar-builds/kept/gpufixes-accept2
cargo build --release $I --features $F --lib > $G 2>&1 && git diff Cargo.lock > /d/pulsar-builds/results/gpufixes/accept/lock.diff && cargo test --release --locked $I --features $F --test render_acceptance --test virtual_geometry_acceptance --test impostor_acceptance --no-run >> $G 2>&1 || { grep -E '^error' -A8 $G | head -40; exit 1; }
mkdir -p $K; cp $T/*.dll $K/; cp $T/deps/{reflection_dylib,ui_dylib,wgpui_dylib,scenedb_api,profiling_api}*.dll $K/ 2>/dev/null; for n in render_acceptance virtual_geometry_acceptance impostor_acceptance; do cp "$(cygpath "$(grep -aoE "D:[^)]*$n-[0-9a-f]+\.exe" $G | tail -1)")" $K/$n.exe; done; git rev-parse HEAD > $K/commit.txt; ls -la $K
date > /d/pulsar-builds/results/gpufixes/accept/ready2; bash /d/pulsar-builds/results/gpufixes/bake-build.sh
