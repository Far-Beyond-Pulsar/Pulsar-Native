#!/usr/bin/env bash
# build.sh, slot 5: both builds' programs (kept/bounced-before, kept/bounced-after). Commits nothing.
. /d/pulsar-builds/jobs/bounced/env.sh; cd $B/slots/5 || exit 1
fresh() { local p; for p in "$@"; do find $p -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch; done; }
prog() { local s=$1 K=$B/kept/bounced-$1 LOG=$B/logs/build-bounced-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release e; [ -e $K/commit.txt ] && return 0
  cargo build --release --locked -p gi-examples --lib --bin interior_walk --bin indoor_cathedral_gi --bin outdoor_gi --bin lamp_room -p meshes-examples -p render_regress --bin render_regress -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/{interior_walk,indoor_cathedral_gi,outdoor_gi,lamp_room,render_regress}.exe $R/*_dylib.dll $R/{scenedb,profiling}_{api,impl}.dll $K/ || return 1; for e in interior_walk indoor_cathedral_gi outdoor_gi lamp_room; do python -I $B/tools/agree.py "$(cygpath -m $K)" $e.exe scenedb_impl.dll profiling_impl.dll | cut -c1-160; [ ${PIPESTATUS[0]} = 0 ] || return 1; done; { git log -1 --format='%H %s'; git submodule status $H $G $F; } > $K/commit.txt; cat $K/commit.txt; }
swap() { git -C $H checkout -q --detach $HE && git -C $G checkout -q --detach $GI && git -C $F checkout -q --detach $LI && fresh $H $G $F; }
back() { git submodule update -q $H $G $F; fresh $H $G $F; }
build() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git checkout -q --detach $MAIN && git submodule sync -q --recursive && git submodule update --init --recursive -q && fresh crates plugins || return 1; prog before || return 1; swap && prog after; local r=$?; back; git status --short; return $r; }
export -f fresh prog swap back build; bash $B/locks/build.sh dots bash -c build 2>&1 | grep -v '^\[lock'; [ -e $B/kept/bounced-after/commit.txt ] && [ -e $B/kept/bounced-before/commit.txt ]
