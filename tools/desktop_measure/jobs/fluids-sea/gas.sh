#!/usr/bin/env bash
# gas.sh: the smoke and fire branch on Vulkan, then DX12, in one turn on the card. Through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; R=/d/pulsar-builds/slots/6/plugins; T=$(cygpath "$(rustc --print target-libdir)"); base=$PATH
unset HELIO_SHADER_FROM_DISK HELIO_SHADER_ROOT
one() { # <api> <folder in bin> <program file> <package folder> <arguments...>
  local api=$1 K=$S/bin/$2 exe=$3 d=$4 t; shift 4; t=$(basename "$exe" .exe); local L=$S/gas-$api/${t%-*}; mkdir -p "$S/gas-$api"
  cd "$d"; export CARGO_MANIFEST_DIR="$(cygpath -w "$d")" PATH="$K:$T:$base" WGPU_BACKEND=$api SCREEN_DUMP_DIR="D:/pulsar-builds/captures/fluid-gas-$api"
  if [ "$api" = dx12 ]; then export VK_LOADER_DRIVERS_DISABLE='*'; else unset VK_LOADER_DRIVERS_DISABLE; fi
  echo "$(cat "$K/commit.txt") $exe on $api, $(date '+%F %T')" > "$L.log"
  pwsh -NoProfile -File "$S/probe.ps1" "$t" "$L.modules.txt" & local probe=$!
  timeout 1500 "$exe" "$@" --test-threads 1 >> "$L.log" 2>&1; local r=$?; echo "exit $r, $(date +%T)" >> "$L.log"; kill $probe 2>/dev/null
  echo "== ${t%-*} on $api: exit $r"; grep -E "^test .*(FAILED|ignored)|test result|panicked|kipping" "$L.log"; }
for api in vulkan dx12; do
  mkdir -p /d/pulsar-builds/captures/fluid-gas-$api
  one $api gas "$(ls $S/bin/gas/fluids_render-*.exe)" $R/installed --nocapture
  for exe in $S/bin/gasfog/*.exe; do case $(basename "$exe") in fog_plugin-*|editor_entries-*|graph_node-*|ray_fog_rows-*|scene_rows-*|volume_guides-*) d=$R/vendor/fog;; *) d=$R/vendor/fog/feature;; esac; one $api gasfog "$exe" $d; done
done
