#!/usr/bin/env bash
# pictures_long.sh <dx12|vulkan>: the pond at rest and in play with time for the ground to load, 4000 frames a view.
. /d/pulsar-builds/fluids-pond/tools/paths.sh
P=D:/pulsar-builds/fluids-pond; b=$1; mkdir -p /d/pulsar-builds/fluids-pond/out-$b-long
export WGPU_BACKEND=$b HARNESS_SETTLE_FRAMES=4000 RUST_LOG=warn,wgpu_core=info,wgpu_hal=warn,fluids_component=info,fluids_plugin=info,voxel_component=info,helio=info
A=from:851.899:835.522:194.553:-5.10:-3.86 B=from:862.535:818.935:180.524:40.58:-50.33 C=from:871.977:857.758:203.732:-31.06:-32.64
pwsh -NoProfile -File $P/tools/modules.ps1 $P/logs/modules-$b.txt &
"$rel/examples/voxel_editor_harness.exe" $P/project/scene/pond.level $P/out-$b-long $A $B $C play hold:40:4 $B $A $C > $P/logs/run-$b-long.log 2>&1
r=$?; echo "exit $r" >> $P/logs/run-$b-long.log; exit $r
