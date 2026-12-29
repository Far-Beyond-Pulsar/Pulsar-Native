#!/usr/bin/env bash
# run.sh, slot 2, after weather/run.sh: tests of Pulsar-Native main ad57a7df on DirectX 12: Plugin_GI's four ray query files and installed_plugins' render_acceptance, one test at a time. Changes no code, commits nothing.
B=/d/pulsar-builds; O=$B/results/ray-tests; MAIN=ad57a7df8fb78c0a6b5968bfad4b71bc2fed0a81; mkdir -p $O; cd $B/slots/2 || exit 1; export B O MAIN
one() { # <package> <tests...>
  local p=$1 K=$B/kept/ray-tests-$1 LOG=$B/logs/build-ray-tests-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release t= n e f; shift; [ -e $K/commit.txt ] && return 0; for n in "$@"; do t="$t --test $n"; done
  just test-crate-release $p $t --no-run > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/*.dll $K/; for f in $R/deps/*.dll; do n=$(basename $f); [ ! -e $K/$n ] || [ ! $f -nt $R/$n ] || cp $f $K/; done
  grep -oE '\(.*\.exe\)' $LOG | tr -d '()' | tr '\\' '/' | while read e; do e=$(cygpath "$e"); [ -e "$e" ] || e=$B/slots/2/$e; n=$(basename "$e"); cp "$e" $K/${n%-*}.exe; done
  for n in "$@"; do python -I $B/tools/agree.py "$(cygpath -m $K)" $n.exe scenedb_impl.dll profiling_impl.dll | cut -c1-200; [ ${PIPESTATUS[0]} = 0 ] || { echo "$n: program and libraries do not belong together"; return 1; }; done; git rev-parse HEAD > $K/commit.txt; }
build() { [ -z "$(git status --short)" ] || { echo "slot 2 has changes"; git status --short; return 1; }; git fetch -q origin main; git checkout -q --detach $MAIN && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1
  find crates/external/scenedb crates/renderer/helio plugins/vendor -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch; python -I $B/tools/testapi.py on plugins/vendor/gi; one helio-pass-gi pixel_gather reflections reflection_flicker vg_ray_proxies; python -I $B/tools/testapi.py off plugins/vendor/gi; one installed_plugins render_acceptance; }
t() { # <package> <test file> <folder to run in>
  local K=$B/kept/ray-tests-$1 o=$O/$2.txt; [ -e $K/commit.txt ] || return; cd $3; PATH="$K:$LIB:$PATH" timeout -k 5 3600 $K/$2.exe --nocapture --test-threads=1 > $o 2>&1; echo "$2: exit $? $(date +%T) $(grep -aE '^test result' $o)"; grep -aE '^test .*FAILED|panicked|(skip|no adapter|not supported)' $o | sort | uniq -c | cut -c1-250 | head -40; }
tests() { export LIB=$(cygpath "$(rustc --print target-libdir)") HELIO_SHADER_HOT_RELOAD=0 VK_LOADER_DRIVERS_DISABLE="*" WGPU_BACKEND=dx12 RUST_BACKTRACE=1; local n; for n in pixel_gather reflections reflection_flicker vg_ray_proxies; do t helio-pass-gi $n $B/slots/2/plugins/vendor/gi/feature; done; t installed_plugins render_acceptance $B/slots/2/plugins/installed; }
export -f one build t tests
bash $B/locks/build.sh ray-query-tests-on-main bash -c build 2>&1 | grep -v '^\[lock'; bash $B/locks/gpu.sh ray-query-tests-on-main bash -c tests 2>&1 | grep -v '^\[lock'; git status --short; git submodule foreach -q 'git status --short' | head; echo "ray tests done $(date +%T)"
