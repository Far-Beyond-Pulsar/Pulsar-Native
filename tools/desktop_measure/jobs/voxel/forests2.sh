#!/usr/bin/env bash
# forests.sh, slot 5, after sea.sh and before ab.sh (it puts the checkout back to 585d818f): the voxel forests near and far. voxel_flight of Pulsar-Native 71c80abed with voxel 81469dc (before) and 3604fdc (after, what it pins): two views each at 2560x1440 with their cost, the generation cost in turns, and four tests of the after side. Nothing is committed.
B=/d/pulsar-builds; O=$B/results/voxel/forests; V=plugins/vendor/voxel; P="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry"; mkdir -p $O; cd $B/slots/5 || exit 1; export B O V P
build() { local s=$1 K=$B/kept/forests-$1 LOG=$B/logs/build-forests-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release; [ -e $K/commit.txt ] && return 0
  find $V -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  cargo build --release --locked -p helio-voxel-examples --lib --bin voxel_flight $P > $LOG 2>&1 || { grep -E '^error' -A10 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/voxel_flight.exe $R/*.dll $K/ && { git rev-parse HEAD; echo "voxel $(git -C $V rev-parse HEAD)"; } > $K/commit.txt; python -I D:/pulsar-builds/tools/agree.py "$(cygpath -m $K)" voxel_flight.exe scenedb_impl.dll profiling_impl.dll || { rm -f $K/commit.txt; echo "$s: program and libraries do not belong together"; return 1; }; echo "voxel_flight $s $(date +%T), voxel $(git -C $V rev-parse --short HEAD)"; }
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin claude/project-thread-tptayg && git checkout -q --detach 71c80abed && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1
  git -C $V fetch -q origin; git -C $V checkout -q --detach 81469dc && build before; local r=$?; git submodule update -q $V; build after || r=1; git status --short
  return $r; }
FAR=3823308.3746049325,-3052412.5617226264,4081521.292592044,0.7735332635423751,-0.006237471181374562,-0.6337250067235346; NEAR=3823653.6267219633,-3052407.1358218547,4081218.6954040485,0.9478961720802885,-0.24673090655795948,-0.20153586952357555; export FAR NEAR
f() { # <side> <view> <name> <env...>
  local s=$1 v=$2 o=$O/$3 e; shift 3; [ -e $o/ok ] && return; mkdir -p $o; [ $v = far ] && e=$FAR || e=$NEAR
  PATH="$B/kept/forests-$s:$LIB:$PATH" timeout -k 5 900 env "$@" HELIO_VOXEL_FLIGHT_SEED=75 HELIO_VOXEL_FLIGHT_HOLD=eye HELIO_VOXEL_FLIGHT_SUN_ELEVATION=40 HELIO_VOXEL_FLIGHT_EYE=$e $B/kept/forests-$s/voxel_flight.exe "$(cygpath -m $o)" 2560 1440 > $o/log.txt 2>&1; local r=$?
  [ $r = 0 ] && touch $o/ok; echo "$(basename $o): exit $r $(date +%T)"; grep -hE 'CHUNKENGINE|GENBENCH|panicked' $o/log.txt | grep -v 'settling frame [0-9]' | cut -c1-600; }
runs() { export LIB=$(cygpath "$(rustc --print target-libdir)") HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=warn; local s v n
  for v in far near; do for s in before after; do f $s $v ${s}_$v HELIO_VOXEL_CHUNKS_ENGINE=1 HELIO_VOXEL_FLIGHT_HOLD_FRAMES=200; done; done
  for n in 1 2 3; do for v in far near; do for s in before after; do f $s $v gen-$n-${v}-$s HELIO_VOXEL_GEN_BENCH=10; done; done; done; }
tests() { cargo test --release --locked -p helio-pass-voxel-planet --test chunks $P -- footprint_placements_are_the_cpus coarse_feature_cells_are_the_cpu_cells features_render_exactly --test-threads 1 > $O/tests.txt 2>&1; echo "chunks: exit $?"; cargo test --release --locked -p helio-pass-voxel-planet --test voxel_pass_graph $P -- chunk_pass_builds_settles >> $O/tests.txt 2>&1; echo "voxel_pass_graph: exit $?"; grep -E '^test |panicked' $O/tests.txt; }
export -f build one f runs tests
P0='2026-12-28 21:44:08' # its place from the first try, whose programs did not start
LOCK_SINCE=$P0 bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; [ -e $B/kept/forests-after/commit.txt ] && [ -e $B/kept/forests-before/commit.txt ] || { echo "no programs"; git checkout -q --detach 585d818f && git submodule update --init --recursive -q; exit 1; }
LOCK_SINCE=$P0 bash $B/locks/timing.sh dots bash $B/locks/gpu.sh dots bash -c runs 2>&1 | grep -v '^\[lock'; git checkout -q --detach 585d818f && git submodule sync -q --recursive && git submodule update --init --recursive -q; git status --short; echo "at $(git log -1 --format=%h), voxel $(git -C $V rev-parse --short HEAD)"; echo "forests done $(date +%T)"
