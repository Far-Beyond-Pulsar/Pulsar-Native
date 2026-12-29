#!/usr/bin/env bash
# run.sh <times|check>, times inside timing.sh, check inside gpu.sh: what the clouds' light costs three times, or the networks' picture and flicker checks once
echo "stopped: the_networks reset the graphics driver of an RTX 3060 (28 Dec); wait for the cheaper version and its steps"; exit 1
B=/d/pulsar-builds; K=$B/kept/clouds; O=$B/results/clouds; cd $O || exit 1; export HELIO_SHADER_HOT_RELOAD=0 PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"
if [ $1 = times ]; then for i in 1 2 3; do o=$O/times-$i.txt; timeout -k 5 600 $K/cloud_trace_gpu.exe --ignored --nocapture what_the_clouds_light_costs > $o 2>&1 & p=$!; sleep 3; [ $i = 1 ] && tasklist //M //FI "IMAGENAME eq cloud_trace_gpu.exe" | grep -oiE 'vulkan-1.dll|nvoglv64.dll|d3d12core.dll|d3d12.dll|nvwgf2umx.dll' | sort -u > $O/modules.txt; wait $p; echo "run $i: exit $?"; grep -a CloudTrace $o; done; nvidia-smi --query-gpu=name,driver_version --format=csv,noheader; cat $O/modules.txt
else o=$O/networks.txt; timeout -k 5 900 $K/cloud_trace_gpu.exe --nocapture the_networks > $o 2>&1; echo "networks: exit $?"; cat $o | cut -c1-300; fi; echo "clouds $1 over $(date +%T)"
