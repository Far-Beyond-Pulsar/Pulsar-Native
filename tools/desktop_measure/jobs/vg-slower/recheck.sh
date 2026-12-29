#!/usr/bin/env bash
# recheck.sh: run through build.sh in slot 7. The failed geometry tests' programs at main, the FXC test at shad and main (CPU only, long), the doc test with its libraries on PATH.
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; S=/d/pulsar-builds/slots/7; cd $S
STD=$(dirname $(ls $(cygpath "$RUSTUP_HOME")/toolchains/1.99.1-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/lib/std-*.dll))
at() { git -C plugins/vendor/meshes checkout -q $1 && git -C plugins/vendor/lights checkout -q $2; }
# The coordinator's extra: prints around the texel outside, at shad; the edit is undone right after the build
F=feature/vg/tests/shadow_casters.rs
$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe -I $J/probe.py plugins/vendor/meshes/$F && TESTS="--test shadow_casters" bash $J/buildtests.sh shad-probe geometry; git -C plugins/vendor/meshes diff --stat; git -C plugins/vendor/meshes checkout -q -- $F; echo "edit undone: $(git -C plugins/vendor/meshes status --short | wc -l) files changed"
PATH="/d/pulsar-builds/target-7/release:/d/pulsar-builds/target-7/release/deps:$STD:$PATH" cargo test --release -p helio-pass-vg -p helio-pass-vg-cull -p helio-pass-vg-raster -p helio-pass-shadow -p helio-pass-mesh-rays -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu --doc > $J/logs/doc-again.log 2>&1; echo "doc test again: exit $?, $(grep '^test result' $J/logs/doc-again.log | tail -1)"
at 53650e797 884226a4f && TESTS='--test mesh_rays_gpu --test shader_validation' bash $J/buildtests.sh main geometry; r=$?
at 21848c1d3 4fcadf3; git submodule status plugins/vendor/meshes plugins/vendor/lights
echo "recheck done $(date +%T)"
