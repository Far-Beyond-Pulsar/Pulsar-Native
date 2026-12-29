#!/usr/bin/env bash
# bake-build.sh, inside build.sh, from slots/4 after accept2-build.sh: Plugin_Bake pull request 9. Its tests (two local lines print the adapter, never committed), and the cathedral with and without its baked visibility
G=/d/pulsar-builds/logs/gpufixes-bake.log; T=/d/pulsar-builds/target-4/release; K=/d/pulsar-builds/kept/gpufixes-bake; B=plugins/vendor/bake; C=plugins/vendor/gi/examples/indoor_cathedral_gi.rs; I="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack"
fail() { echo "FAILED: $1"; grep -E '^error' -A8 $G | head -40; exit 1; }
git -C $B checkout -q --detach 8768f0eb167b44f08ab16df2c4c38e3287b23bce || fail checkout
sed -i 's/wgpu::Instance::new(helio_core::wgpu_instance_descriptor())/wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env())/; s/^\( *\)let features = required_wgpu_features(helio::usable_adapter_features(&adapter));/\1eprintln!("adapter {:?}", adapter.get_info().backend);\n&/' $B/host/tests/common/mod.rs
sed -i 's/new_without_display_handle())/new_without_display_handle().with_env())/; s/^\( *\)let (device, queue) = pollster::block_on(adapter.request_device/\1eprintln!("adapter {:?}", adapter.get_info().backend);\n&/' $B/vendor/nebula/crates/nebula-visibility/tests/pvs_bake.rs
[ "$(git -C $B grep -c 'with_env()' -- host/tests/common/mod.rs vendor/nebula/crates/nebula-visibility/tests/pvs_bake.rs | wc -l)" = 2 ] || fail "the edit did not fit"; git -C $B diff > /d/pulsar-builds/results/gpufixes/bake/local-edits.patch
S="-p nebula-visibility -p helio-bake-host $I --features scenedb_impl/gpu"
cargo build --release $S --lib > $G 2>&1 && cargo test --release --locked $S --no-run >> $G 2>&1 || fail tests
mkdir -p $K/tests $K/pvs $K/nopvs; cp $T/*.dll $K/tests/; cp $T/deps/{reflection_dylib,ui_dylib,wgpui_dylib,scenedb_api,profiling_api,helio_dylib}*.dll $K/tests/ 2>/dev/null
grep -aoE '\(D:[^)]*\.exe\)' $G | tr -d '()' | while read -r x; do f=$(basename "$(cygpath "$x")"); cp "$(cygpath "$x")" "$K/tests/${f%-*}.exe"; done; grep -a 'Executable' $G
E="--bin interior_walk --bin indoor_cathedral_gi --bin outdoor_gi -p gi-examples --lib $I --features scenedb_impl/gpu,scenedb_impl/telemetry"
grep -q '^ *\.with_pvs(),$' $C || fail "no with_pvs line"
for v in pvs nopvs; do [ $v = pvs ] || sed -i '/^ *\.with_pvs(),$/d' $C
  cargo build --release --locked $E >> $G 2>&1 || fail "cathedral $v"; cp $T/indoor_cathedral_gi.exe $T/*_dylib.dll $T/{scenedb,profiling}_{api,impl}.dll $K/$v/; done
git -C plugins/vendor/gi checkout -q -- examples; ls $K/*; echo "bake build done $(date +%T)"
