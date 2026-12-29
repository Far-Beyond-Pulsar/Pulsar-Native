#!/usr/bin/env bash
# chain.sh: after both builds: keep the editor, then the editor baseline (timed) on both APIs
cd /d/pulsar-builds/slots/2; L=/d/pulsar-builds/locks; R=/d/pulsar-builds/results/baseline-efcfe2ee5
grep -q 'Finished' ../../logs/build-editor-main.log || { echo "editor build did not finish"; tail -5 ../../logs/build-editor-main.log; exit 1; }
K=/d/pulsar-builds/kept/editor-fps-A; ls $K | grep -i 'pulsar_engine' 
E=$(cygpath -m "$(find $K -name pulsar_engine.exe | head -1)"); [ -n "$E" ] || { echo "no editor in the kept folder"; exit 1; }
export PATH="$(dirname "$(cygpath "$E")"):$(cygpath "$(rustc --print target-libdir)"):$PATH" BASE_CWD=D:/pulsar-builds/jobs/editor-fps
for api in vulkan dx12; do bash $L/timing.sh desktop bash $L/gpu.sh desktop python D:/pulsar-builds/jobs/baseline/baseline.py "$E" D:/pulsar-builds/results/baseline-efcfe2ee5/editor $api ${1:-intel_sponza,intel_sponza_curtains,intel_sponza_ivy,zeroday,intel_jungle_ruins} > $R/editor-$api.log 2>&1; echo "$api exit $?"; grep -E 'DEVICE|settled|lost|ENDED|closed|NOT FREE|Traceback|Error' $R/editor-$api.log | cut -c1-260; grep -E "gpu_ms" $R/editor-$api.log | cut -c1-330; done
