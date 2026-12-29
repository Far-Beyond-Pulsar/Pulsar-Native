#!/usr/bin/env bash
# closecheck.sh, inside gpu.sh, from slots/2: a short safety run of W on DirectX 12 (levels changed, played once), closed as its close button does
B=/d/pulsar-builds; J=$B/jobs/editor-fps; o=$J/safety/close-W-dx12.out; : > $o; python -I $B/jobs/phw/closeshot.py $(cygpath -m $o) D:/pulsar-builds/jobs/editor-fps/shots/closing-close-W > $o.shot 2>&1 & w=$!
JOB_SECONDS=200 JOB_VULKAN= JOB_RT=1 JOB_DARK=1 JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project JOB_KEPT=W JOB_TAG=close-W-dx12 bash $J/runref.sh safety > $J/safety/close-W-dx12.out 2>&1; grep -E 'SAFETY .*\{|asked to close|editor closed' $J/safety/close-W-dx12.out | cut -c1-300; kill $w 2>/dev/null; cat $J/safety/close-W-dx12.out.shot
