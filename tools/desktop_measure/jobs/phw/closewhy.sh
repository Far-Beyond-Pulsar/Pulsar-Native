#!/usr/bin/env bash
# closewhy.sh, inside gpu.sh, from slots/2: a short safety run (about 5 minutes) of P and W on DirectX 12, and a picture of the window while it is asked to close
B=/d/pulsar-builds; J=$B/jobs/editor-fps
for k in W P; do o=$J/safety/short-$k-dx12.out; : > $o; python -I $B/jobs/phw/closeshot.py $(cygpath -m $o) D:/pulsar-builds/jobs/editor-fps/shots/closing-short-$k > $o.shot 2>&1 & w=$!
  JOB_SECONDS=200 JOB_VULKAN= JOB_RT=1 JOB_DARK=1 JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project JOB_KEPT=$k JOB_TAG=short-$k-dx12 bash $J/runref.sh safety > $o 2>&1; echo "$k: $(grep -E 'editor closed' $o)"; kill $w 2>/dev/null; cat $o.shot; done
