#!/usr/bin/env bash
# inside build.sh, from slots/1: build vg_stress again, copy it with its libraries, and start the copy without the card.
export HELIO_VG_STRESS_SKIP_PROVISION=1
K=/d/pulsar-builds/jobs/blog-pictures/run-bounds
cargo build --locked --release -p meshes-examples --bin vg_stress --features vg-stress || exit 1
R="$(cygpath "$CARGO_TARGET_DIR")/release"; L="$(cygpath "$(rustc --print target-libdir)")"
mkdir -p $K && cp "$R/vg_stress.exe" "$R"/*.dll "$L"/std-*.dll $K/ || exit 1
$K/vg_stress.exe --prepare && echo PREPARED
