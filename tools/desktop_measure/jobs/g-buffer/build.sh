#!/usr/bin/env bash
# build.sh, slot 3: "Prototype a smaller G-buffer": a = Pulsar-Native main 37737d43 (56 bytes a pixel), b = claude/project-thread-xr5irx at 7186aa3a (44); programs in kept/g-buffer-a and -b. Commits nothing.
until [ ! -e /d/pulsar-builds/logs/slot3.busy ]; do sleep 5; done # the rain's second run is using the checkout
B=/d/pulsar-builds; cd $B/slots/3 || exit 1; export B
fresh() { find crates plugins -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch; }
prog() { local s=$1 K=$B/kept/g-buffer-$1 LOG=$B/logs/build-g-buffer-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release e; [ -e $K/commit.txt ] && return 0; git checkout -q --detach $2 && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1; fresh
  cargo build --release --locked -p gi-examples --lib --bin interior_walk --bin outdoor_gi -p lights-examples --bin light_benchmark -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/{interior_walk,outdoor_gi,light_benchmark}.exe $R/*_dylib.dll $R/{scenedb,profiling}_{api,impl}.dll $K/ || return 1; for e in interior_walk outdoor_gi light_benchmark; do python -I $B/tools/agree.py "$(cygpath -m $K)" $e.exe scenedb_impl.dll profiling_impl.dll | cut -c1-160; [ ${PIPESTATUS[0]} = 0 ] || return 1; done; git log -1 --format='%H %s' > $K/commit.txt; echo "$s built $(date +%T): $(cat $K/commit.txt)"; }
build() { rm -f plugins/installed/tests/zz_baseline_bench.rs; [ -z "$(git status --short)" ] || { echo "slot 3 has changes"; git status --short; return 1; }; git fetch -q origin main claude/project-thread-xr5irx; prog a 37737d43 && prog b 7186aa3a; git status --short; }
export -f fresh prog build; bash $B/locks/build.sh smaller-g-buffer bash -c build 2>&1 | grep -v '^\[lock'; echo "g-buffer built $(date +%T)"
