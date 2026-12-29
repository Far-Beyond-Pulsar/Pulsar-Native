#!/usr/bin/env bash
# fine.sh: 6deade7b1 on Vulkan, then DX12: all of fluids_render with its pictures, all test programs of the fog crate; the pass lists once.
# Through gpu.sh from slots/6. No test is changed; DX12 also hides the Vulkan drivers from the program
S=/d/pulsar-builds/fluids-sea; R=/d/pulsar-builds/slots/6/plugins; T=$(cygpath "$(rustc --print target-libdir)"); base=$PATH
unset HELIO_SHADER_FROM_DISK HELIO_SHADER_ROOT; export HELIO_SHADER_HOT_RELOAD=0
one() { # <api> <folder in bin> <program file> <package folder> <arguments...>
  local api=$1 K=$S/bin/$2 exe=$3 d=$4 t; shift 4; t=$(basename "$exe" .exe); mkdir -p $S/fine-$api /d/pulsar-builds/captures/fluid-fine-$api; local L=$S/fine-$api/${t%-*}
  cd $d; export CARGO_MANIFEST_DIR="$(cygpath -w $d)" PATH="$K:$T:$base" WGPU_BACKEND=$api SCREEN_DUMP_DIR=D:/pulsar-builds/captures/fluid-fine-$api
  if [ $api = dx12 ]; then export VK_LOADER_DRIVERS_DISABLE='*'; else unset VK_LOADER_DRIVERS_DISABLE; fi
  echo "$(cat $K/commit.txt) $exe on $api, $(date '+%F %T')" > $L.log
  pwsh -NoProfile -File $S/probe.ps1 "$t" $L.modules.txt & local probe=$!
  timeout 1500 "$exe" "$@" --test-threads 1 >> $L.log 2>&1; local r=$?; echo "exit $r, $(date +%T)" >> $L.log; kill $probe 2>/dev/null
  echo "== ${t%-*} on $api: exit $r"; grep -E "^test .*(FAILED|ignored)|test result|panicked|kipping" $L.log; }
for api in vulkan dx12; do
  one $api fine "$(ls $S/bin/fine/fluids_render-*.exe)" $R/installed --nocapture
  for exe in $S/bin/finefog/*.exe; do one $api finefog "$exe" $R/vendor/fog/feature; done
done
one vulkan fine "$(ls $S/bin/fine/gpu_local-*.exe)" $R/installed --nocapture plugin_pass_lists
