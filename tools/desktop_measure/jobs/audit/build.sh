#!/usr/bin/env bash
# build.sh, slot 5: impostor_acceptance and virtual_geometry_acceptance of Pulsar-Native 3033 at 6e1a7a61b, kept in kept/audit. The checkout stays there until run.sh is over, because the tests read files of it. Commits nothing.
B=/d/pulsar-builds; K=$B/kept/audit; O=$B/results/audit; cd $B/slots/5 || exit 1
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin 6e1a7a61b086a522a17c5562db9a2335d8d30f80 pull/3033/head; git checkout -q --detach 6e1a7a61b086a522a17c5562db9a2335d8d30f80 && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1
  find plugins/vendor/{gi,meshes,bake,lights} crates/renderer/helio -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  echo "at $(git log -1 --format='%h %s'), gi $(git -C plugins/vendor/gi rev-parse --short HEAD), meshes $(git -C plugins/vendor/meshes rev-parse --short HEAD), bake $(git -C plugins/vendor/bake rev-parse --short HEAD), helio $(git -C crates/renderer/helio rev-parse --short HEAD)"
  just test-crate-release installed_plugins --test impostor_acceptance --test virtual_geometry_acceptance --no-run > $O/build.log 2>&1 || { grep -E '^error' -A10 $O/build.log | head -40; tail -n 5 $O/build.log; return 1; }
  R=$(cygpath "$CARGO_TARGET_DIR")/release; mkdir -p $K; for f in $R/*.dll; do n=$(basename $f); [ -e $R/deps/$n ] && [ $R/deps/$n -nt $f ] && f=$R/deps/$n; cp $f $K/; done
  for t in impostor_acceptance virtual_geometry_acceptance; do e=$(ls -t $R/deps/$t-*.exe | head -1); cp $e $K/$t.exe; echo "$t built $(date -r $e '+%F %T')"; done; git rev-parse HEAD > $K/commit.txt; }
export -f one; export B K O; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "audit build: exit $r $(date +%T)"; exit $r
