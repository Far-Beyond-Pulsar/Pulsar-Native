#!/usr/bin/env bash
# run2.sh <times|check>, both inside timing.sh (nobody at the PC, nothing else on the card): what the clouds' light costs, three times; then, last, the networks' picture and flicker checks, once.
# The first version of the check reset the graphics driver of an RTX 3060. This one adds 16 paths a frame over 64 frames (read 28 Dec). If the driver resets: no second try.
B=/d/pulsar-builds; K=$B/kept/clouds2; O=$B/results/clouds2; cd $B/slots/3 || exit 1; export HELIO_SHADER_HOT_RELOAD=0 PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"; cd $O || exit 1 # the toolchain is the checkout's
mods() { tasklist //M //FI "IMAGENAME eq cloud_trace_gpu.exe" | grep -oiE 'vulkan-1.dll|nvoglv64.dll|d3d12core.dll|nvwgf2umx.dll' | sort -u > $O/modules-$1.txt; }
resets() { pwsh -NoProfile -Command "\$e = Get-WinEvent -FilterHashtable @{LogName='System'; StartTime=[datetime]'$1'; Id=4101,153,14,13} -ErrorAction SilentlyContinue | Where-Object ProviderName -match 'nvlddmkm|Display'; 'driver resets or errors in the Windows log since $1: ' + @(\$e).Count; \$e | Select-Object -First 5 | ForEach-Object { \$_.TimeCreated.ToString('T') + ' ' + \$_.Id + ' ' + \$_.ProviderName }"; }
if [ "$1" = list ]; then $K/cloud_trace_gpu.exe --list; echo "starts: exit $?"; exit; fi
b=$(date '+%F %T')
if [ "$1" = times ]; then for i in 1 2 3; do timeout -k 5 600 $K/cloud_trace_gpu.exe --ignored --nocapture what_the_clouds_light_costs > times-$i.txt 2>&1 & p=$!; sleep 4; mods times; wait $p; r=$?; echo "run $i: exit $r"; [ $r = 0 ] || { tail -n 5 times-$i.txt; exit 1; }; done
else [ -e networks.txt ] && { echo "the check ran before; not again"; exit 1; }; timeout -k 5 900 $K/cloud_trace_gpu.exe --nocapture the_networks > networks.txt 2>&1 & p=$!; sleep 4; mods check; wait $p; echo "networks: exit $?"; fi
nvidia-smi --query-gpu=name,driver_version --format=csv,noheader; resets "$b"; echo "clouds $1 over $(date +%T)"
