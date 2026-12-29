#!/usr/bin/env bash
# rules.sh: sky tests, the lone foliage test and the level save at 9fd8153b3 (claude/fluid-rules). Through gpu.sh from slots/6
# Some sky tests ignore WGPU_BACKEND, so the DX12 runs hide the Vulkan drivers from the program (no test is changed)
S=/d/pulsar-builds/fluids-sea; K=$S/bin/rules; export HELIO_SHADER_HOT_RELOAD=0
for api in vulkan dx12; do ( W=$S/rules-sky-$api; mkdir -p $W; export WGPU_BACKEND=$api; [ $api = dx12 ] && export VK_LOADER_DRIVERS_DISABLE='*'
  export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" CARGO_MANIFEST_DIR='D:\pulsar-builds\slots\6\plugins\vendor\sky\feature'; cd /d/pulsar-builds/slots/6/plugins/vendor/sky/feature
  for t in cloud_weather_gpu cloud_trace_gpu night_sky_gpu clouds_in_flight_gpu cloud_wind_gpu cloud_rays_gpu sky_radiance_gpu sky_ambient_chain_gpu; do
    exe=$(ls $K/$t-*.exe) || { echo "$t: no program"; continue; }; echo "$(cat $K/commit.txt) $exe on $api, $(date '+%F %T')" > $W/$t.log
    pwsh -NoProfile -File $S/probe.ps1 "$(basename $exe .exe)" $W/$t.modules.txt & probe=$!
    timeout 900 "$exe" --nocapture --test-threads 1 >> $W/$t.log 2>&1; r=$?; echo "exit $r, $(date +%T)" >> $W/$t.log; kill $probe 2>/dev/null
    echo "== $t on $api: exit $r"; grep -E "^test .*(FAILED|ignored)|test result|panicked|kipping|cover: |kind: " $W/$t.log; done ); done
export RUN_LIMIT=1800
echo "== foliage, alone"; bash $S/run.sh rules render_acceptance dx12 rules-idle run-rules-idle a_realtime_viewport_keeps_rendering_animated_content
echo "== level save"; bash $S/run.sh rules level_editor vulkan rules-save run-rules-save a_level_save_files_the_voxel_edits_beside_it
