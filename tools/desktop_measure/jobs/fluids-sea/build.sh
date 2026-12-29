#!/usr/bin/env bash
# build.sh: both versions, one after the other, in one build turn. Through locks/build.sh from slots/6.
# The implementation libraries are built in the same command and selection as the tests (justfile, impls).
S=/d/pulsar-builds/fluids-sea; cd /d/pulsar-builds/slots/6
SEL="-p installed_plugins -p helio-pass-sky -p helio-pass-cables -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
at() { # <commit>: a clean checkout with its submodules
  [ -z "$(git status --porcelain)" ] || { echo "the slot has changes"; git status --short | head; exit 3; }
  git checkout -q --detach "$1" && git submodule sync -q --recursive && git submodule update -q --init --recursive --jobs 8 && [ -z "$(git status --porcelain)" ] || { echo "could not check out $1"; exit 3; }; git log -1 --oneline; }
make() { # <name> <cargo arguments...>
  local n=$1; shift; cargo "$@" --release $SEL --message-format json-render-diagnostics > $S/logs/$n.json 2> $S/logs/$n.log || { echo "$n failed"; grep -A12 "^error" $S/logs/$n.log | head -60; exit 1; }; tail -1 $S/logs/$n.log; }
rm -rf $S/bin; mkdir -p $S/bin
at 6c7770fd4f2b37a38b3e6e1e43bdd855d3e7cbbd; make build-before build --lib --test fluids_render; bash $S/keep.sh before build-before
at ee6ce5bd3ba0fa45c240ec877a9ec968910f3842; touch $S/bin/before-ready
make build-after build --lib --test fluids_render; bash $S/keep.sh after build-after; touch $S/bin/after-ready
T=; for t in render_acceptance cable_meshes absent_plugins cloud_weather_gpu cloud_wind_gpu clouds_in_flight_gpu cloud_trace_gpu cloud_rays_gpu night_sky_gpu sky_ambient_chain_gpu sky_radiance_gpu demand_binding; do T="$T --test $t"; done
make build-rest build --lib $T; bash $S/keep.sh after build-rest
make build-units test --no-run --lib; bash $S/keep.sh after build-units
touch $S/bin/rest-ready
