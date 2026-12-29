#!/usr/bin/env bash
# buildbench.sh, inside build.sh, from slots/3: the baseline bench, kept with its libraries in kept/bench-main
just test-crate-release installed_plugins --test zz_baseline_bench --no-run || exit 1
R=$(cygpath "$CARGO_TARGET_DIR")/release; K=/d/pulsar-builds/kept/bench-main-ahead; mkdir -p $K; cp $R/*.dll $K/; cp $R/deps/$(ls -t $R/deps | grep -E '^zz_baseline_bench-[0-9a-f]+\.exe$' | head -1) $K/zz_baseline_bench.exe; git rev-parse --short HEAD > $K/commit.txt
