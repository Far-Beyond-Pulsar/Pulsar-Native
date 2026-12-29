#!/usr/bin/env bash
# build3.sh, slot 5, one build place: interior_walk of 2747 at 7f2750788 (glass2), the cheaper thin glass. Nothing committed; the checkout goes back to 3893d7e14.
B=/d/pulsar-builds; cd $B/slots/5 || exit 1
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
fresh() { find plugins/vendor/gi plugins/vendor/meshes plugins/vendor/lights crates/renderer/helio -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch; }
walk() { local s=$1 c=$2 f=plugins/vendor/gi/examples/common.rs K=$B/kept/$1 LOG=$B/logs/build-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release r; [ -e $K/commit.txt ] && return 0; at $c || { echo "checkout failed"; return 1; }; fresh
  if [ $s = glassraw ]; then python $B/jobs/glass/keep.py D:/pulsar-builds/slots/5/$f || return 1; git -C plugins/vendor/gi diff --stat; fi
  echo "$s $(date +%T) at $(git log -1 --format='%h %s'), gi $(git -C plugins/vendor/gi rev-parse --short HEAD), meshes $(git -C plugins/vendor/meshes rev-parse --short HEAD), lights $(git -C plugins/vendor/lights rev-parse --short HEAD), helio $(git -C crates/renderer/helio rev-parse --short HEAD)"
  cargo build --release --locked -p gi-examples --lib --bin interior_walk -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry > $LOG 2>&1; r=$?; git -C plugins/vendor/gi checkout -q -- examples
  [ $r = 0 ] && mkdir -p $K && cp $R/interior_walk.exe $R/*_dylib.dll $R/{scenedb,profiling}_{api,impl}.dll $K/ && git rev-parse HEAD > $K/commit.txt || { grep -E '^error' -A10 $LOG | head -50; return 1; }; }
tests() { local K=$B/kept/glass-tests O=$B/results/glass/gitests R=$(cygpath "$CARGO_TARGET_DIR")/release; [ -e $K/list.txt ] && return 0; mkdir -p $O; at abb8168ebc39b503df593bfeeff4f0a3f8908ce4 || return 1; fresh
  just test-crate-release helio-pass-gi --test reflection_flicker --test reflections --no-run > $O/build.log 2>&1 || { tail -n 30 $O/build.log; return 1; }; keep $K $O/build.log; }
keep() { local K=$1 R=$(cygpath "$CARGO_TARGET_DIR")/release e f n; mkdir -p $K; cp $R/*.dll $K/ 2>/dev/null; for f in $R/deps/*.dll; do n=$(basename $f); [ ! -e $K/$n ] || [ ! $f -nt $R/$n ] || cp $f $K/; done
  grep -oE '\(.*\.exe\)' $2 | tr -d '()' | tr '\\' '/' | while read e; do e=$(cygpath "$e"); [ -e "$e" ] || e=$B/slots/5/$e; cp "$e" $K/; basename "$e"; done | grep -vE '^(scenedb|profiling)_' > $K/list; mv $K/list $K/list.txt; cat $K/list.txt; }
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin pull/2747/head; local r=0; walk glass2 7f2750788ca457ddb349d0054b206416467118a9 || r=1; at 3893d7e14; git status --short; echo "back at $(git log -1 --format=%h)"; return $r; }
export -f one at fresh walk tests keep; export B; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "glass2 build: exit $r $(date +%T)"; exit $r
