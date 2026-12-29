#!/usr/bin/env bash
# safety.sh <dx12|vulkan> [editor], inside gpu.sh, from slots/2: 15 minutes of the editor at work on one API, then its log is kept in safety/<editor>-<api>/ and searched
J=/d/pulsar-builds/jobs/editor-fps; K=${2:-B}; D=$J/safety/$K-$1; F=/d/pulsar-builds/target-2/pulsar; A=$J/caches-safety-$1; mkdir -p $D; rm -rf $A; mkdir -p $A; cp -p $F/* $A/ 2>/dev/null
back() { rm -f $F/*.bin; cp -p $A/* $F/; rm -rf $A; }; trap back EXIT
v=; [ $1 = dx12 ] || v=1; touch $D/started
JOB_VULKAN=$v JOB_RT=1 JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project JOB_KEPT=$K JOB_TAG=$K-$1 bash $J/runref.sh safety; r=$?
for l in $(find "$(cygpath "$APPDATA")/Pulsar/Pulsar_Engine/data/logs" -name "*.log" -newer $D/started); do cp -p "$l" $D/$(basename $(dirname $l))-$(basename $l); done
echo "== log search ($(cat $D/*.log | wc -l) lines)"; grep -hE 'Engine device' $D/*.log | cut -c1-250 | sort | uniq -c | head -4
for w in 'device is lost|device lost|DeviceLost|device was lost' '[^e] lost|lost ' 'Parent device' 'alidation' 'panicked' 'stall' 'timed out|timeout' 'resize wait timed out' 'DXGI_ERROR|D3D12 ERROR|VUID|VK_ERROR' 'Z ERROR '; do echo "'$w': $(cat $D/*.log | grep -ciE "$w") lines"; cat $D/*.log | grep -iE "$w" | sed -E 's/^[^ ]+ +//' | cut -c1-400 | sort | uniq -c | sort -rn | head -6; done; echo "pictures for a search of lost writes: $(ls $J/shots/blocks-$K-$1 | wc -l), not searched (needs Pillow)"; exit $r
