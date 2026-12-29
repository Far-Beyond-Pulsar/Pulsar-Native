#!/usr/bin/env bash
# calm.sh: e5fab3a4e: first boat.sh, then on Vulkan, then DX12: all of fluids_render with its pictures
# Through gpu.sh from slots/6. No test is changed; DX12 also hides the Vulkan drivers from the program
S=/d/pulsar-builds/fluids-sea; R=/d/pulsar-builds/slots/6/plugins; T=$(cygpath "$(rustc --print target-libdir)"); base=$PATH
unset HELIO_SHADER_FROM_DISK HELIO_SHADER_ROOT; export HELIO_SHADER_HOT_RELOAD=0
one() { # <api> <folder in bin> <program file> <package folder> <arguments...>
  local api=$1 K=$S/bin/$2 exe=$3 d=$4 t; shift 4; t=$(basename "$exe" .exe); mkdir -p $S/calm-$api /d/pulsar-builds/captures/fluid-calm-$api; local L=$S/calm-$api/${t%-*}
  cd $d; export CARGO_MANIFEST_DIR="$(cygpath -w $d)" PATH="$K:$T:$base" WGPU_BACKEND=$api SCREEN_DUMP_DIR=D:/pulsar-builds/captures/fluid-calm-$api
  if [ $api = dx12 ]; then export VK_LOADER_DRIVERS_DISABLE='*'; else unset VK_LOADER_DRIVERS_DISABLE; fi
  echo "$(cat $K/commit.txt) $exe on $api, $(date '+%F %T')" > $L.log
  pwsh -NoProfile -File $S/probe.ps1 "$t" $L.modules.txt & local probe=$!
  timeout 1500 "$exe" "$@" --test-threads 1 >> $L.log 2>&1; local r=$?; echo "exit $r, $(date +%T)" >> $L.log; kill $probe 2>/dev/null
  echo "== ${t%-*} on $api: exit $r"; grep -E "^test .*(FAILED|ignored)|test result|panicked|kipping|SKIPPED" $L.log; }
bash $S/boat.sh
for api in vulkan dx12; do
  one $api calm "$(ls $S/bin/calm/fluids_render-*.exe)" $R/installed --nocapture
done
