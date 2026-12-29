#!/usr/bin/env bash
# tests-run2.sh, inside gpu.sh, from slots/4: shader_reload with hot reload on; the post-process tests marked "requires a GPU"
H=/d/pulsar-builds/slots/4/crates/renderer/helio/crates; R=/d/pulsar-builds/results/gpufixes/tests; K=/d/pulsar-builds/kept/gpufixes-B-tests-helio; export RUST_BACKTRACE=1 PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"
cd $H/helio && env -u HELIO_SHADER_HOT_RELOAD timeout 120 $K/shader_reload-*.exe --nocapture --test-threads=1 > $R/shader_reload2.log 2>&1; echo "shader_reload: $? $(grep -a '^test result' $R/shader_reload2.log)"
cd $H/passes/3d/helio-pass-postprocess; for n in helio_pass_postprocess bloom_invalid_input; do timeout 120 $K/$n-*.exe --ignored --nocapture --test-threads=1 > $R/$n-gpu.log 2>&1; echo "$n --ignored: $? $(grep -a '^test result' $R/$n-gpu.log)"; done
grep -aE "FAILED|panicked" -A2 $R/shader_reload2.log $R/*-gpu.log | head -30
