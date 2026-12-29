#!/usr/bin/env bash
# rtests.sh <vulkan|dx12>, inside gpu.sh, from slots/3: every built render test of main, one after the other
A=$1; O=/d/pulsar-builds/results/baseline-efcfe2ee5/tests-$A; T=/d/pulsar-builds/target-3/release; mkdir -p $O; cd /d/pulsar-builds/slots/3/plugins/installed || exit 1
export WGPU_BACKEND=$A SCREEN_DUMP_DIR=$(cygpath -m $O) PATH="$T:$T/deps:$(cygpath "$(rustc --print target-libdir)"):$PATH" CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/3/plugins/installed
for e in $(grep -oE 'deps.[a-z0-9_]+-[0-9a-f]+\.exe' /d/pulsar-builds/logs/build-tests-main.log | cut -c6- | sort -u); do n=${e%-*}; case $n in texture_feedback_end_to_end|*) ;; esac
  s=$(date +%s); timeout -k 5 1500 "$T/deps/$e" --nocapture --test-threads=1 > $O/$n.log 2>&1; r=$?; echo "$n: exit $r, $(( $(date +%s)-s )) s, $(grep -h '^test result' $O/$n.log | cut -c1-110)"; grep -hE '^    [a-z_:0-9]+$' $O/$n.log | sort -u; done
