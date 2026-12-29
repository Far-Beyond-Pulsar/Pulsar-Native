#!/usr/bin/env bash
# light2.sh, slot 2: the VG traversal fix (Meshes 249), the programs of the give-back kit, the editor's start times (after the sea's confirming run in slot 5), the fog shader (Fog 66), then the second clouds measurement. The give-back kit's runs go in between as soon as jobs/give-back/after.txt names the commit to measure.
B=/d/pulsar-builds; cd $B/slots/2 || exit 1; gb() { sleep 5; [ -z "$1" ] && [ ! -s $B/jobs/give-back/after.txt ] || bash $B/jobs/give-back/run.sh; }
bash $B/jobs/vgcull/run.sh; gb build; until [ -e $B/logs/sea3.done ]; do sleep 10; done; gb; bash $B/jobs/boot/run.sh; gb; bash $B/jobs/boot/fog.sh; gb; bash $B/jobs/clouds/light2-run.sh; gb
