#!/usr/bin/env bash
# buildfix.sh, slot 5: virtual_geometry_acceptance of 3033 at 0a59797f5, kept in kept/auditfix. Commits nothing.
B=/d/pulsar-builds; K=$B/kept/auditfix; O=$B/results/audit; cd $B/slots/5 || exit 1
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin pull/3033/head; git checkout -q --detach 0a59797f569cf1b3deaeb80e51655e49080e765a && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1
  find plugins/vendor/{gi,meshes,bake,lights} crates/renderer/helio -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  echo "at $(git log -1 --format='%h %s'), gi $(git -C plugins/vendor/gi rev-parse --short HEAD), meshes $(git -C plugins/vendor/meshes rev-parse --short HEAD), bake $(git -C plugins/vendor/bake rev-parse --short HEAD), helio $(git -C crates/renderer/helio rev-parse --short HEAD)"
  just test-crate-release installed_plugins --test virtual_geometry_acceptance --no-run > $O/buildfix.log 2>&1 || { grep -E '^error' -A10 $O/buildfix.log | head -40; tail -n 5 $O/buildfix.log; return 1; }
  R=$(cygpath "$CARGO_TARGET_DIR")/release; mkdir -p $K; for f in $R/*.dll; do n=$(basename $f); [ -e $R/deps/$n ] && [ $R/deps/$n -nt $f ] && f=$R/deps/$n; cp $f $K/; done
  for t in virtual_geometry_acceptance; do e=$(ls -t $R/deps/$t-*.exe | head -1); cp $e $K/$t.exe; echo "$t built $(date -r $e '+%F %T')"; done; git rev-parse HEAD > $K/commit.txt; }
export -f one; export B K O; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "auditfix build: exit $r $(date +%T)"; exit $r
