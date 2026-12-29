#!/usr/bin/env bash
# inside build.sh, from slots/8: compile the package project's game as the editor's Build will (its Windows entry package, same target folder)
P=/d/pulsar-builds/projects/packages-grids-talk
bash /d/pulsar-builds/jobs/packages-grids/pg.sh sync || exit 1
export PATH="$(cygpath "$CARGO_TARGET_DIR")/release:$(cygpath "$(rustc --print target-libdir)"):$PATH"; E="$(cygpath "$CARGO_TARGET_DIR")/release/examples/entry_windows.exe"
export CARGO_TARGET_DIR='D:\pulsar-builds\target-8\game'; cd $P || exit 1
mapfile -t args < <("$E" 'D:\pulsar-builds\projects\packages-grids-talk' | tr -d '\r'); [ ${#args[@]} -gt 3 ] || { echo "no entry package"; exit 1; }
printf 'cargo build --release'; printf ' %s' "${args[@]}"; echo
s=$(date +%s); cargo build --release "${args[@]}"; r=$?; echo "entry build exit $r after $(( $(date +%s) - s )) s"; exit $r
