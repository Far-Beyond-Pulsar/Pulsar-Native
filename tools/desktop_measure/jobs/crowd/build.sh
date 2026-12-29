#!/usr/bin/env bash
# build.sh, slot 5: the crowd timing. A = main d55480baf, B = 6362cb685 (pull request 3034): crowd_frames of both, and B's whole-frame tests. Each kept with its own DLLs in kept/crowdtime-<side>. The checkout stays at B, because the tests read files of it (jobs/crowd/back.sh puts it back). Commits nothing.
B=/d/pulsar-builds; O=$B/results/crowd; cd $B/slots/5 || exit 1; export B O
TESTS="--test skinned_materials --test ray_tier_acceptance --test render_acceptance --test mesh_instance_sets --test mesh_object_clade --test virtual_geometry_acceptance --test shader_reload --test level_editor --test runtime_render_parity"; export TESTS
side() { local s=$1 c=$2 t=$3 K=$B/kept/crowdtime-$1 R=$(cygpath "$CARGO_TARGET_DIR")/release f n e x; [ -e $K/commit.txt ] && return 0; git checkout -q --detach $c && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1
  find crates/core plugins/vendor crates/renderer/helio plugins/installed -name .git -prune -o -name target -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  echo "$s $(date +%T) at $(git log -1 --format='%h %s'), npcs $(git -C plugins/vendor/npcs rev-parse --short HEAD), meshes $(git -C plugins/vendor/meshes rev-parse --short HEAD), helio $(git -C crates/renderer/helio rev-parse --short HEAD)"
  just test-crate-release installed_plugins $t --no-run > $O/build-$s.log 2>&1 || { grep -E '^error' -A10 $O/build-$s.log | head -40; tail -n 5 $O/build-$s.log; return 1; }
  mkdir -p $K; for f in $R/*.dll; do n=$(basename $f); [ -e $R/deps/$n ] && [ $R/deps/$n -nt $f ] && f=$R/deps/$n; cp $f $K/; done
  for x in $(echo $t | sed 's/--test//g'); do e=$(ls -t $R/deps/$x-*.exe | head -1); cp $e $K/$x.exe; echo "$x built $(date -r $e '+%F %T')"; done; git rev-parse HEAD > $K/commit.txt; }
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin main claude/project-thread-sh8vro; side A d55480baf "--test crowd_frames" && side B 6362cb685 "--test crowd_frames $TESTS"; }
export -f one side; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "crowd build: exit $r $(date +%T)"; exit $r
