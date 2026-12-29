#!/usr/bin/env bash
# ab.sh <plain|planet> <dx12|vulkan>: main (A) against PR 2627 (B) in turns A B B A, then B with a 60 fps limit, in one quiet stretch
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/2; x=$1-$2-front
bash $L/timing.sh editor-fps bash $J/pacerun.sh A-$x-1 B-$x-1 B-$x-2 A-$x-2 B-$x-3-fps60 > $J/ab-$1-$2.log 2>&1; echo "$1 $2: exit $?"; grep -E 'exit [0-9]|Parsec connected' $J/ab-$1-$2.log | cut -c1-700
