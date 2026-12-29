#!/usr/bin/env bash
# build.sh, slot 5, one build place: the editor with every plugin and editor_flight of main 585d818f. voxel-after: as main has it (voxel 5b77bed, f40faf582 plus one line in an example). voxel-before: the same engine with voxel 13b8c18.
# Beside each, voxel_flight, the terrain's own flight program (kept/voxflight-<side>), and voxflight-square: the same engine with voxel ba36a3b, the head of Plugin_Voxel 77 (no editor).
# The checkout stays at 585d818f, main's own plugins, because the runs start from it. Commits nothing.
B=/d/pulsar-builds; cd $B/slots/5 || exit 1; V=plugins/vendor/voxel
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
side() { local s=$1 LOG=$B/logs/build-voxel-$1.log; [ -e $B/kept/voxel-$s/commit.txt ] && return 0; find $V plugins/vendor/{water,fluids} crates/renderer/helio -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print 2>/dev/null | xargs touch
  echo "$s $(date +%T) at $(git log -1 --format='%h %s'), voxel $(git -C $V rev-parse --short HEAD), water $(git -C plugins/vendor/water rev-parse --short HEAD), helio $(git -C crates/renderer/helio rev-parse --short HEAD)"
  just editor-flight --help > $LOG 2>&1; r=$?; [ $r = 0 ] || { grep -E '^error' -A10 $LOG | head -40; tail -n 3 $LOG; return 1; }
  bash $B/locks/keep.sh voxel $s && echo "voxel $(git -C $V rev-parse HEAD)" >> $B/kept/voxel-$s/commit.txt; }
flight() { local s=$1 K=$B/kept/voxflight-$1 LOG=$B/logs/build-voxflight-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release; [ -e $K/commit.txt ] && return 0
  cargo build --release -p helio-voxel-examples --lib --bin voxel_flight -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry > $LOG 2>&1 || { grep -E '^error' -A10 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/voxel_flight.exe $R/*.dll $K/ && { git rev-parse HEAD; echo "voxel $(git -C $V rev-parse HEAD)"; } > $K/commit.txt; python -I D:/pulsar-builds/tools/agree.py "$(cygpath -m $K)" voxel_flight.exe scenedb_impl.dll profiling_impl.dll || { rm -f $K/commit.txt; echo "$s: program and libraries do not belong together"; return 1; }; echo "voxel_flight $s $(date +%T), voxel $(git -C $V rev-parse --short HEAD)"; }
one() { local r=0; [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; at 585d818f || return 1; side after || return 1; flight after || r=1
  git -C $V fetch -q origin main; git -C $V checkout -q --detach 13b8c18 && side before && flight before || r=1; git -C $V fetch -q origin pull/77/head && git -C $V checkout -q --detach ba36a3bd0bde8116495fbae6f1833b4d1f2fa1ba && touch $V/feature/src/chunks/residency.rs && flight square || r=1; git submodule update -q $V; git status --short; return $r; }
export -f one at side flight; export B V; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "voxel build: exit $r $(date +%T)"; exit $r
