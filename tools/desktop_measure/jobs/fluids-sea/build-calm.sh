#!/usr/bin/env bash
# build-calm.sh: claude/fluid-glow at e5fab3a4e (frames wait for the physics): fluids_render. Through locks/build.sh from slots/6

S=/d/pulsar-builds/fluids-sea; cd /d/pulsar-builds/slots/6; C=e5fab3a4ef8432be1d7888ebaaa71e4d5469fe66
bad() { echo "$1"; touch $S/calm-failed; exit 1; }
[ -z "$(git status --porcelain)" ] || bad "the slot has changes"
git checkout -q --detach $C && git submodule sync -q --recursive && git submodule update -q --init --recursive --jobs 8 && [ -z "$(git status --porcelain)" ] || bad "could not check out $C"
git log -1 --oneline; git submodule status plugins/vendor/fluids plugins/vendor/water plugins/vendor/sky plugins/vendor/lights plugins/vendor/fog crates/renderer/helio
IMPL="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
make() { # <name> <package pattern> <cargo arguments...>
  local n=$1 K=$S/bin/$1 want=$2; shift 2; mkdir -p $K
  cargo build --release $IMPL "$@" --message-format json-render-diagnostics > $S/logs/build-$n.json 2> $S/logs/build-$n.log || { grep -A14 "^error" $S/logs/build-$n.log | head -80; bad "$n failed"; }
  tail -1 $S/logs/build-$n.log
  grep -a '"test":true' $S/logs/build-$n.json | grep -E "$want" | grep -o '"executable":"[^"]*\.exe"' | cut -d'"' -f4 | sed 's/\\\\/\//g' | sort -u | while read -r e; do cp -v "$(cygpath "$e")" $K/; done
  cp -p /d/pulsar-builds/target-6/release/*.dll $K/; git rev-parse HEAD > $K/commit.txt; }
make calm . --lib --test fluids_render --test gpu_local -p installed_plugins -p helio-pass-sky -p helio-pass-cables
touch $S/bin/calm-ready
