#!/usr/bin/env bash
# build-clouds.sh: cloud_costs again (it did not link the plugins), with the sky plugin at 9094fff and at c7b3f5d. Through locks/build.sh from slots/6
S=/d/pulsar-builds/fluids-sea; cd /d/pulsar-builds/slots/6; X=plugins/installed/tests/cloud_costs.rs
bad() { echo "$1"; exit 1; }
trap 'cd /d/pulsar-builds/slots/6; rm -f '$X'; git submodule update -q plugins/vendor/sky; git status --short' EXIT
[ -z "$(git status --porcelain)" ] && [ "$(git rev-parse --short=9 HEAD)" = 9fd8153b3 ] || bad "the slot is not as it was left"
cp $S/cloud_costs.rs $X
for v in "clouds-before 9094fff detail_lod_bias" "clouds-after c7b3f5d CLOUD_FIELD"; do set -- $v; K=$S/bin/$1; mkdir -p $K; git -C plugins/vendor/sky checkout -q --detach $2 || bad "no sky at $2"
  cargo build --lib --test cloud_costs --release -p installed_plugins -p helio-pass-sky -p helio-pass-cables -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu --message-format json-render-diagnostics > $S/logs/build-$1.json 2> $S/logs/build-$1.log || { grep -A14 "^error" $S/logs/build-$1.log | head -60; bad "$1 failed"; }
  tail -1 $S/logs/build-$1.log; e=$(grep -a '"test":true' $S/logs/build-$1.json | grep -o '"executable":"[^"]*\.exe"' | cut -d'"' -f4 | sed 's/\\\\/\//g' | head -1); cp "$(cygpath "$e")" /d/pulsar-builds/target-6/release/*.dll $K/; echo "$(git rev-parse HEAD) sky $2" > $K/commit.txt
  echo "$1: $3 found $(cat $K/cloud_costs-*.exe $K/*.dll | grep -aoF $3 | wc -l) times"; cat $K/cloud_costs-*.exe $K/*.dll | grep -aqF $3 || bad "$1 has not the sky's shaders"; done
touch $S/bin/clouds-ready
