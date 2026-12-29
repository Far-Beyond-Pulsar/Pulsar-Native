#!/usr/bin/env bash
# build.sh <A|C>, slot 5: the NPC benchmark (npcs_frames) before (A: a0f5582b with C's two test files) and after (C: 8f496939) the fix. Kept in kept/npcs-<side>; the checkout goes back to 3893d7e14 (the upscalers') inside the build place. Commits nothing.
B=/d/pulsar-builds; S=$1; LOG=$B/logs/build-npcs-$S.log; K=$B/kept/npcs-$S; [ $S = A ] && C=a0f5582b05c702a3690e8935b875cfee0b6f6554 || C=8f496939d8ce91793bc4f9b47b9d9a8aaeafe136; [ -e $K/commit.txt ] && exit 0; cd $B/slots/5 || exit 1; : > $LOG
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; at $C || { echo "checkout failed"; at 3893d7e14; return 1; }
  [ $S = C ] || git checkout 8f496939d8ce91793bc4f9b47b9d9a8aaeafe136 -- plugins/installed/tests/npcs_frames.rs plugins/installed/tests/common/side_by_side.rs; echo "$S at $(git log -1 --format=%h), npcs $(git -C plugins/vendor/npcs log -1 --format=%h)"; git status --short
  just test-crate-release installed_plugins --test npcs_frames --no-run >> $LOG 2>&1; r=$?; R=$(cygpath "$CARGO_TARGET_DIR")/release
  if [ $r = 0 ]; then e=$(ls -t $R/deps/npcs_frames-*.exe | head -1); mkdir -p $K; for f in $R/*.dll; do n=$(basename $f); [ -e $R/deps/$n ] && [ $R/deps/$n -nt $f ] && f=$R/deps/$n; cp $f $K/; done; cp $e $K/npcs_frames.exe && git rev-parse HEAD > $K/commit.txt; echo "built $(date -r $e '+%F %T')"; fi
  git reset -q; git checkout -q -- plugins/installed/tests; at 3893d7e14; echo "back at $(git log -1 --format=%h)"; git status --short; return $r; }
export -f one at; export B S LOG K C; bash $B/locks/build.sh npcs bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "$S: exit $r $(date +%T)"; [ $r = 0 ] || grep -E '^error' -A12 $LOG | head -40; exit $r
