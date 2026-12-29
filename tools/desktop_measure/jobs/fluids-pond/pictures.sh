#!/usr/bin/env bash
# pictures.sh <dx12|vulkan>: the pond at rest and in play, from the three cameras. Started through gpu.sh from slots/6.
. /d/pulsar-builds/fluids-pond/tools/paths.sh
P=D:/pulsar-builds/fluids-pond; b=$1
export WGPU_BACKEND=$b HARNESS_SETTLE_FRAMES=120 RUST_LOG=warn,wgpu_core=info,wgpu_hal=warn,fluids_component=info,fluids_plugin=info,voxel_component=info,helio=info
A=from:851.899:835.522:194.553:-5.10:-3.86 B=from:862.535:818.935:180.524:40.58:-50.33 C=from:871.977:857.758:203.732:-31.06:-32.64
"$rel/examples/voxel_editor_harness.exe" $P/project/scene/pond.level $P/out-$b $A $B $C play $B hold:20:4 $A $C > $P/logs/run-$b.log 2>&1
r=$?; echo "exit $r" >> $P/logs/run-$b.log; exit $r
