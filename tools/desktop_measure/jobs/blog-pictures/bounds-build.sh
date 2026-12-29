#!/usr/bin/env bash
# inside build.sh, from slots/1 (already on 254e1277 with my overlay): vg_stress, then its meshes prepared without the card.
export HELIO_VG_STRESS_SKIP_PROVISION=1
cargo build --locked --release -p meshes-examples --bin vg_stress --features vg-stress || exit 1
export PATH="$(cygpath "$(rustc --print target-libdir)"):$PATH"
"$(cygpath "$CARGO_TARGET_DIR")/release/vg_stress.exe" --prepare && echo PREPARED
