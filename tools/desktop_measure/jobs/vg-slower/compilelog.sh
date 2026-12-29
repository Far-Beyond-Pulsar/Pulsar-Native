#!/usr/bin/env bash
# compilelog.sh [build]: inside gpu.sh. One capture of crowd-forest with the compile log on
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; b=${1:-shad22}; o=$J/runs-log/$b; mkdir -p $o; bash $J/cache.sh 22 || exit 1
RUST_LOG="warn,helio::compile=info,wgpu_hal=warn,naga=warn" HELIO_VG_PROFILE=1 VG_STRESS_CAPTURE=$(cygpath -m $o) VG_STRESS_CAPTURE_ONLY=crowd-forest VG_STRESS_SHOTS=D:/pulsar-builds/jobs/vg-slower/shots.json VG_STRESS_CAPTURE_WAIT_MIN=5 timeout 600 /d/pulsar-builds/kept/vg-$b/vg_stress.exe > $o/log.txt 2>&1; echo "$b: exit $?, compile lines $(grep -c 'waited' $o/log.txt)"; grep -i "vgcull" $o/log.txt | head -40
