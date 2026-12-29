#!/usr/bin/env bash
# job.sh, slot 2, after probes-lens/run.sh: what a crowd costs. installed_plugins' crowd_frames at Pulsar-Native A = e04b8fbe6 and B = 8771ee799 (its merge): timings A B A B with the PC to itself, B with spans, B with pictures, then three test files of B. Commits nothing.
B=/d/pulsar-builds; O=$B/results/crowd; mkdir -p $O; cd $B/slots/2 || exit 1
bash $B/jobs/lights93/run.sh # asked for before the crowd; its editors are built while the voxel planet waits
export B O
side() { local s=$1 c=$2 K=$B/kept/crowd-$1 LOG=$B/logs/build-crowd-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release f n e t=; [ -e $K/commit.txt ] && return 0; shift 2
  git checkout -q --detach $c && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1; find crates/external/scenedb crates/renderer/helio plugins/vendor/meshes -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  for n in "$@"; do t="$t --test $n"; done; just test-crate-release installed_plugins $t --no-run > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/*.dll $K/; for f in $R/deps/*.dll; do n=$(basename $f); [ ! -e $K/$n ] || [ ! $f -nt $R/$n ] || cp $f $K/; done
  grep -oE '\(.*\.exe\)' $LOG | tr -d '()' | tr '\\' '/' | while read e; do e=$(cygpath "$e"); [ -e "$e" ] || e=$B/slots/2/$e; n=$(basename "$e"); cp "$e" $K/${n%-*}.exe; done
  for n in "$@"; do python -I $B/tools/agree.py "$(cygpath -m $K)" $n.exe scenedb_impl.dll profiling_impl.dll | cut -c1-200; [ ${PIPESTATUS[0]} = 0 ] || { echo "$s $n: program and libraries do not belong together"; return 1; }; done
  git rev-parse HEAD > $K/commit.txt; echo "$s built $(date +%T) at $(git log -1 --format='%h %s')"; }
one() { [ -z "$(git status --short)" ] || { echo "slot 2 has changes"; git status --short; return 1; }; git fetch -q origin main; side A e04b8fbe6 crowd_frames && side B 8771ee799 crowd_frames mesh_instance_sets ray_tier_acceptance skinned_materials; }
c() { # <side> <name> <env...>
  local s=$1 n=$2 t; shift 2; [ -e $O/$n.ok ] && return; t=$(date +%s); PATH="$B/kept/crowd-$s:$LIB:$PATH" timeout -k 5 2400 env "$@" $B/kept/crowd-$s/crowd_frames.exe --ignored --nocapture > $O/$n.txt 2>&1; local r=$?; [ $r = 0 ] && touch $O/$n.ok; echo "$n: exit $r, $(( $(date +%s)-t )) s $(date +%T), $(grep -aE '^test result|panicked' $O/$n.txt | head -2 | tr '\n' ' ')"; }
env0() { export LIB=$(cygpath "$(rustc --print target-libdir)") HELIO_SHADER_HOT_RELOAD=0; }
times() { env0; local n s; for n in 1 2; do for s in A B; do c $s time-$n-$s CROWD_FRAMES_COUNTS=1000,10000; done; done; }
rest() { env0; c B spans-1000 CROWD_FRAMES_COUNTS=1000 CROWD_FRAMES_SPANS=200; c B spans-10000 CROWD_FRAMES_COUNTS=10000 CROWD_FRAMES_SPANS=200; mkdir -p $O/pictures; c B pictures-10000 CROWD_FRAMES_COUNTS=10000 CROWD_FRAMES_PICTURES=6 CROWD_FRAMES_DIR=$(cygpath -m $O/pictures); ls $O/pictures
  local n; for n in mesh_instance_sets ray_tier_acceptance skinned_materials; do PATH="$B/kept/crowd-B:$LIB:$PATH" timeout -k 5 3000 $B/kept/crowd-B/$n.exe --nocapture --test-threads=1 > $O/test-$n.txt 2>&1; echo "$n: exit $? $(date +%T)"; grep -aE '^test .*(ok|FAILED|ignored)$|^test result|panicked' $O/test-$n.txt | cut -c1-250; done; }
export -f side one c env0 times rest
bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; [ -e $B/kept/crowd-B/commit.txt ] || { echo "no programs"; echo "crowd done"; exit 1; }
bash $B/locks/timing.sh dots bash $B/locks/gpu.sh dots bash -c times 2>&1 | grep -v '^\[lock'; bash $B/locks/gpu.sh dots bash -c rest 2>&1 | grep -v '^\[lock'; git status --short; echo "crowd done $(date +%T)"
