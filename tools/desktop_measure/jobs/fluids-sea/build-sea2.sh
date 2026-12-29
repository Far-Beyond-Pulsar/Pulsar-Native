#!/usr/bin/env bash
# build-sea2.sh: claude/fluid-rules at 9fd8153b3, which holds all of claude/project-thread-ak92h5 at faea59fa3: the picture tests (sea2) first, then the
# rest (rules), then the cloud timing once more with the sky plugin at 9094fff. Through locks/build.sh from slots/6
S=/d/pulsar-builds/fluids-sea; cd /d/pulsar-builds/slots/6; C=9fd8153b3848237b71c442cf00ce28f784b0a282; X=plugins/installed/tests/cloud_costs.rs
bad() { echo "$1"; [ -e $S/bin/sea2-ready ] || touch $S/build-failed; touch $S/rules-failed; exit 1; }
trap 'cd /d/pulsar-builds/slots/6; rm -f '$X'; git submodule update -q plugins/vendor/sky; git status --short' EXIT
[ -z "$(git status --porcelain)" ] || bad "the slot has changes"
git checkout -q --detach $C && git submodule sync -q --recursive && git submodule update -q --init --recursive --jobs 8 && [ -z "$(git status --porcelain)" ] || bad "could not check out $C"
git log -1 --oneline; git submodule status plugins/vendor/fluids plugins/vendor/water plugins/vendor/sky plugins/vendor/fog plugins/vendor/foliage crates/renderer/helio
rm -rf $S/tree; mkdir -p $S/tree; git ls-files -z --recurse-submodules -- "*.rs" "*.toml" "*.wgsl" | tar --null -T - -cf - | tar -xf - -C $S/tree || bad "could not copy the source"; echo "$(find $S/tree -name "*.wgsl" | wc -l) shader files kept"
make() { # <name> <tests...>
  local n=$1 K=$S/bin/$1 T= t; shift; mkdir -p $K; for t in "$@"; do T="$T --test $t"; done
  cargo build --lib $T --release -p installed_plugins -p helio-pass-sky -p helio-pass-cables -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu --message-format json-render-diagnostics > $S/logs/build-$n.json 2> $S/logs/build-$n.log || { grep -A14 "^error" $S/logs/build-$n.log | head -80; bad "$n failed"; }
  tail -1 $S/logs/build-$n.log
  grep -a '"test":true' $S/logs/build-$n.json | grep -o '"executable":"[^"]*\.exe"' | cut -d'"' -f4 | sed 's/\\\\/\//g' | sort -u | while read -r e; do cp -v "$(cygpath "$e")" $K/; done
  cp -p /d/pulsar-builds/target-6/release/*.dll $K/; echo "$(git rev-parse HEAD) sky $(git -C plugins/vendor/sky rev-parse --short HEAD)" > $K/commit.txt; }
make sea2 fluids_render; touch $S/bin/sea2-ready
cp $S/cloud_costs.rs $X
make rules render_acceptance level_editor cloud_costs cloud_weather_gpu cloud_trace_gpu night_sky_gpu clouds_in_flight_gpu cloud_wind_gpu cloud_rays_gpu sky_radiance_gpu sky_ambient_chain_gpu; touch $S/bin/rules-ready
git -C plugins/vendor/sky checkout -q --detach 9094fff || bad "no sky at 9094fff"; make rules-sky-before cloud_costs; touch $S/bin/rules-costs-ready
