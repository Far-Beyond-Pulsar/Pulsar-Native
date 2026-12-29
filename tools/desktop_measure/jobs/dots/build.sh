#!/usr/bin/env bash
# build.sh <main|branch>: builds the walk, the cathedral, the comparison cases and the ray tier test of one side, keeps them in kept/dots-<side>. both in slot 2: main efcfe2ee5, branch 3d2352efd. Commits nothing.
B=/d/pulsar-builds; L=$B/locks; S=$1; n=2; [ $S = main ] && C=efcfe2ee5 || C=3d2352efd; K=$B/kept/dots-$S; G=plugins/vendor/gi; LOG=$B/logs/build-dots-$S.log; cd $B/slots/$n || exit 1; : > $LOG
say() { echo "$(date +%T) $*"; }
[ -z "$(git status --short)" ] || { say "slot 2 has changes"; git status --short; exit 1; }
  git fetch -q origin claude/project-thread-moxov4 && git checkout -q --detach $C && git submodule sync -q --recursive && git submodule update --init --recursive -q || { say "checkout failed"; exit 1; }
say "$S at $(git log -1 --format=%h), gi $(git -C $G log -1 --format=%h), voxel $(git -C plugins/vendor/voxel log -1 --format=%h)"
one() { mkdir -p $K; R=$(cygpath "$CARGO_TARGET_DIR")/release; cp $B/jobs/dots/dump-walk.rs $G/examples/interior_walk.rs
  cargo build --release --locked -p gi-examples --lib --bin interior_walk --bin indoor_cathedral_gi --bin outdoor_gi -p helio-voxel-examples --bin voxel_craft --bin render_regress -p render_regress -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry >> $LOG 2>&1; r=$?; git -C $G checkout -q -- examples; [ $r = 0 ] || return $r
  cp $R/{interior_walk,indoor_cathedral_gi,outdoor_gi,voxel_craft,render_regress}.exe $R/*_dylib.dll $R/{scenedb,profiling}_{api,impl}.dll $K/; git rev-parse HEAD > $K/commit.txt; }
export -f one; export B K G LOG
bash $L/build.sh dots bash -c one; say "$S walk and cases: exit $?"; grep -E '^error' -A8 $LOG | head -30
git status --short; [ -e $K/render_regress.exe ] && [ "$(cat $K/commit.txt)" = "$(git rev-parse HEAD)" ]
