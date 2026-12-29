#!/usr/bin/env bash
# tests-b.sh, inside build.sh, from slots/4: builds the tests of Fog (this workspace) and of the three Helio crates (Helio's own workspace)
G=/d/pulsar-builds/logs; T=/d/pulsar-builds/target-4/release
collect() { O=/d/pulsar-builds/kept/gpufixes-B-tests-$1; rm -rf $O; mkdir -p $O; grep "Executable" $2 | sed 's/.*(\(.*\))/\1/' | tr -d '\r' | while read -r e; do case "$e" in ?:*) ;; *) e="$PWD/$e" ;; esac; cp "$(cygpath "$e")" $O/; done; cp $T/*.dll $O/ 2>/dev/null; cp $T/deps/*_impl*.dll $O/ 2>/dev/null; ls $O | grep -c exe; }
I="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
cargo build --release --locked -p helio-pass-volumetric-fog $I --lib > $G/gpufixes-tests-fog.log 2>&1 && cargo test --release --locked -p helio-pass-volumetric-fog $I --no-run >> $G/gpufixes-tests-fog.log 2>&1 && collect fog $G/gpufixes-tests-fog.log || { echo "fog tests failed to build"; grep -E "^error" -A8 $G/gpufixes-tests-fog.log | head -40; }
cd crates/renderer/helio || exit 1
P="-p helio-pass-postprocess -p helio-frame-api -p helio -p helio-scenedb-impl -p helio-profiling-impl"
cargo build --release --locked $P --lib > $G/gpufixes-tests-helio.log 2>&1 && cargo test --release --locked $P --no-run >> $G/gpufixes-tests-helio.log 2>&1 && collect helio $G/gpufixes-tests-helio.log || { echo "helio tests failed to build"; grep -E "^error" -A8 $G/gpufixes-tests-helio.log | head -40; exit 1; }
