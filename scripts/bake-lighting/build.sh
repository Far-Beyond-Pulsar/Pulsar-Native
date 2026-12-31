#!/usr/bin/env bash
# build.sh tests|plugins|editor : inside locks/build.sh, from the slot. Compiles, keeps the programs in kept/bake-lighting-<what>, changes no code.
while [ -e /d/pulsar-builds/jobs/bake-lighting/moving ]; do sleep 2; done # the checkout is being moved
what=$1; J=/d/pulsar-builds/jobs/bake-lighting; L=$J/results/build-$what.log; R=/d/pulsar-builds/target-$PULSAR_SLOT/release; K=/d/pulsar-builds/kept/bake-lighting-$what
git log -1 --format='%H %s'; I=$(just --evaluate impls); F=$(just --evaluate impl_features)
if [ $what = tests ]; then
  S="--release --locked -p bake_plugin -p helio-bake-host -p helio_tests $I --features $F --test level_bake --test capture_frame --test lightmap_frame --test visibility_frame --test reference_gpu"
  cargo build ${S} --lib --message-format short > $L 2>&1 && cargo test $S --no-run --message-format short > $J/results/build-tests-run.log 2>&1; r=$?
  cat $J/results/build-tests-run.log >> $L 2>/dev/null
elif [ $what = plugins ]; then
  S="--release --locked -p installed_plugins $I --features $F --test plugin_contracts --test absent_plugins --test level_editor --test default_pipelines --test render_acceptance"
  cargo build $S --lib --message-format short > $L 2>&1 && cargo test $S --no-run --message-format short > $J/results/build-plugins-run.log 2>&1; r=$?
  cat $J/results/build-plugins-run.log >> $L 2>/dev/null
elif [ $what = rerun ]; then
  S="--release --locked -p installed_plugins $I --features $F --test plugin_contracts --test level_editor"
  cargo build $S --lib --message-format short > $L 2>&1 && cargo test $S --no-run --message-format short > $J/results/build-rerun-run.log 2>&1; r=$?
  cat $J/results/build-rerun-run.log >> $L 2>/dev/null
else
  S="--release --locked -p pulsar_engine $I --features pulsar_engine/link-plugins,$F"
  cargo build $S --message-format short > $L 2>&1; r=$?
fi
grep -hE "(^| )error(\[|:)" $L | cut -c1-400 | head -40; tail -2 $L; [ $r = 0 ] || exit $r
[ ! -e $K ] || mv $K $K-old-$(date +%H%M%S); mkdir -p $K; cp $R/*.dll $K/; git rev-parse HEAD > $K/commit.txt
if [ $what != editor ]; then cp $R/deps/*-????????????????.dll $K/ 2>/dev/null
  grep -oE '\([^()]*\.exe\)' $J/results/build-$what-run.log | tr -d '()' | while read -r e; do cp $R/deps/"$(basename "$(cygpath -u "$e")")" $K/; done
else cp $R/pulsar_engine.exe $K/; cp "$(cygpath "$(rustc --print target-libdir)")"/std-*.dll $K/; fi
du -sh $K; ls $K/*.exe
