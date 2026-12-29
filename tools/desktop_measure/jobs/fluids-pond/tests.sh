#!/usr/bin/env bash
# tests.sh <test> [dx12|vulkan]: a built test program, run where cargo runs it. Started through gpu.sh from slots/6.
. /d/pulsar-builds/fluids-pond/tools/paths.sh
P=/d/pulsar-builds/fluids-pond; t=$1; b=$2; n=$t${b:+-$b}
[ -n "$b" ] && export WGPU_BACKEND=$b || unset WGPU_BACKEND
K=/d/pulsar-builds/fluids-pond/bin-59ce69f61; exe=$(ls $K/$t-*.exe); export PATH="$K:$PATH"; [ -x "$exe" ] || { echo "no program for $t"; exit 2; }
mkdir -p $P/dumps-$n; export SCREEN_DUMP_DIR=D:/pulsar-builds/fluids-pond/dumps-$n
cd /d/pulsar-builds/slots/6/plugins/installed && export CARGO_MANIFEST_DIR='D:\pulsar-builds\slots\6\plugins\installed'
"$exe" --nocapture > $P/logs/test-$n.log 2>&1
r=$?; echo "exit $r" >> $P/logs/test-$n.log; exit $r
