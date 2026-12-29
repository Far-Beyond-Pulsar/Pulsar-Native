#!/usr/bin/env bash
# build-gas.sh: claude/fluid-gas, through locks/build.sh from slots/6. The picture tests first, in the selection of build.sh; the
# fog crates' tests in one of their own, because theirs turn on `host-rows`, which a game never has.
S=/d/pulsar-builds/fluids-sea; cd /d/pulsar-builds/slots/6; C=1c846bde189d86e0f9f4603e4dc6524510a9ca02
bad() { echo "$1"; touch $S/build-failed; exit 1; }
[ -z "$(git status --porcelain)" ] || bad "the slot has changes"
git checkout -q --detach $C && git submodule sync -q --recursive && git submodule update -q --init --recursive --jobs 8 && [ -z "$(git status --porcelain)" ] || bad "could not check out $C"
git log -1 --oneline; git submodule status plugins/vendor/fog plugins/vendor/fluids plugins/vendor/sky crates/renderer/helio
IMPL="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
make() { # <name> <folder> <programs: awk pattern on the package id> <cargo arguments...>
  local n=$1 K=$S/bin/$2 want=$3; shift 3; mkdir -p "$K"
  cargo "$@" --release $IMPL --message-format json-render-diagnostics > $S/logs/$n.json 2> $S/logs/$n.log || { grep -A14 "^error" $S/logs/$n.log | head -80; bad "$n failed"; }
  tail -1 $S/logs/$n.log
  grep -a '"test":true' $S/logs/$n.json | grep -E "$want" | grep -o '"executable":"[^"]*\.exe"' | cut -d'"' -f4 | sed 's/\\\\/\//g' | sort -u | while read -r e; do cp -v "$(cygpath "$e")" "$K/"; done
  cp -p /d/pulsar-builds/target-6/release/*.dll "$K/"; git rev-parse HEAD > "$K/commit.txt"; ls -la "$K" | grep -E '_impl|_api'; }
make build-gas gas . build --lib --test fluids_render -p installed_plugins -p helio-pass-sky -p helio-pass-cables
make build-gasfog gasfog '"package_id":"[^"]*(vendor/fog|volumetric-fog|fog_plugin)' build --lib --tests -p helio-pass-volumetric-fog -p fog_plugin
touch $S/bin/gas-ready
