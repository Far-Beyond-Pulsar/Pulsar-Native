#!/usr/bin/env bash
# gitests.sh build: item 5 (run them with jobs/glass/tests.sh guide-tests guide/gitests), all tests of helio-pass-gi at 584147848 (engine 64e123171), built in slot 5 and kept in kept/guide-tests, run on both APIs one test at a time. Commits nothing.
B=/d/pulsar-builds; G=plugins/vendor/gi; K=$B/kept/guide-tests; O=$B/results/guide/gitests; mkdir -p $O; cd $B/slots/5 || exit 1
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; local r; at 64e12317112fdb0fb558dd1657e8586d81c53761 && git -C $G fetch -q origin 584147848592ef02163a4a2ea4718d192108596f && git -C $G checkout -q --detach 584147848592ef02163a4a2ea4718d192108596f || { at 3893d7e14; return 1; }
  find $G -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch; just test-crate-release helio-pass-gi --no-run > $O/build.log 2>&1; r=$?
  if [ $r = 0 ]; then mkdir -p $K; R=$(cygpath "$CARGO_TARGET_DIR")/release; cp $R/*.dll $K/ 2>/dev/null; for f in $R/deps/*.dll; do n=$(basename $f); [ ! -e $K/$n ] || [ ! $f -nt $R/$n ] || cp $f $K/; done; grep -oE '\(.*\.exe\)' $O/build.log | tr -d '()' | tr '\\' '/' | while read e; do e=$(cygpath "$e"); [ -e "$e" ] || e=$B/slots/5/$e; cp "$e" $K/; basename "$e"; done | grep -vE '^(scenedb|profiling)_|^pulsar_workspace' > $K/list.txt; cat $K/list.txt; else tail -n 30 $O/build.log; fi
  git -C $G checkout -q -- .; at 3893d7e14; git status --short; return $r; }
case $1 in build) export -f one at; export B G K O; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "gi tests build: exit $r $(date +%T)"; exit $r;;
esac
