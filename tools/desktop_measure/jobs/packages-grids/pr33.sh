#!/usr/bin/env bash
# inside build.sh, from slots/8: the pulsar program of d95250021, then Input PR 33's budgets three times, then the submodule and Cargo.lock back as they were
in=plugins/vendor/input_plugin; J=/d/pulsar-builds/jobs/packages-grids; rm -f $J/work/ready
[ -f $J/work/checked-out ] || { echo "the checkout is being changed: stopped"; exit 75; }
git log -1 --format="engine %H"; git submodule status | grep -v "^ "
sel=(-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --release)
cargo build -p pulsar_engine "${sel[@]}" --features "pulsar_engine/link-plugins,scenedb_impl/gpu"; e=$?; echo "editor build exit $e"; [ $e = 0 ] || exit $e
bash /d/pulsar-builds/locks/keep.sh packages-grids editor4
cargo build -p pulsar_package "${sel[@]}" --features scenedb_impl/gpu; e=$?; echo "pulsar build exit $e"; ls -la --time-style=+%T /d/pulsar-builds/target-8/release/pulsar.exe
bash $J/pg.sh allow; r=$?; echo "allow exit $r"; grep -c acme.talk /d/pulsar-builds/projects/packages-grids-talk/.pulsar/build/game/Cargo.toml
git status --short; cp Cargo.lock $J/work/Cargo.lock.before-pr33
back() { git -C $in checkout -q --detach d440e750d63fbc3764484fb98e4db2ac11422a29; cp $J/work/Cargo.lock.before-pr33 Cargo.lock; git -C $in log -1 --format="back on %h"; git status --short; [ $e = 0 ] && touch $J/work/ready; }
trap back EXIT
git -C $in checkout -q --detach 866e6ee || exit 1
bash $J/extra-tests.sh budgets pr33 3
echo "Cargo.lock change:"; diff $J/work/Cargo.lock.before-pr33 Cargo.lock
