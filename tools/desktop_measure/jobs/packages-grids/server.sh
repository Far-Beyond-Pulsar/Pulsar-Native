#!/usr/bin/env bash
# inside build.sh, from slots/8, no graphics card: issue 2875's server tests three times. Gives the turn back while the editor session still needs the checkout
G=/d/pulsar-builds/logs/packages-grids
grep -q "editor closed" $G/look.log || { echo "not ready: the editor session is not over"; exit 75; }
git checkout -q --detach a497b5f6b && git submodule update --recursive || exit 1
git log -1 --format="engine %H"; git status --short; git submodule status | grep -v "^ "
sel=(--release -p pulsar_game -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu --lib)
cargo build "${sel[@]}" > $G/server-build.txt 2>&1; e=$?; echo "build exit $e"; [ $e = 0 ] || { grep -A12 "^error" $G/server-build.txt | head -60; exit $e; }
for i in 1 2 3; do cargo test "${sel[@]}" -- --nocapture server:: save::tests::directed save::tests::served > $G/server-$i.txt 2>&1; echo "run $i exit $?"; done
exit 0
