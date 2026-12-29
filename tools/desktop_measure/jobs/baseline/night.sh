#!/usr/bin/env bash
# night.sh, from slots/3: once try2 shows a picture that is not black (Sponza is dark in the editor too: mean 1.0 of 255), the timed blocks, then all again in the opposite order
J=/d/pulsar-builds/jobs/baseline; L=/d/pulsar-builds/locks; O=/d/pulsar-builds/results/baseline-efcfe2ee5/bench
until grep -qs '^test result' $O/try2-720-vulkan/log.txt; do sleep 15; done
b=$(sed -n 's/^BRIGHT native //p' $O/try2-720-vulkan/log.txt); echo "try2: brightness ${b:-none}"; awk -v b="${b:-0}" 'BEGIN{exit !(b>0.3)}' || { echo "still dark, nothing timed"; exit 1; }
t() { bash $L/timing.sh desktop bash $J/levels.sh "$@" > /d/pulsar-builds/logs/levels-$1-$2-$4.log 2>&1; echo "== $*: exit $?"; grep -E 'exit [0-9]|Parsec connected|NOT QUIET|interruptions' /d/pulsar-builds/logs/levels-$1-$2-$4.log | cut -c1-420; }
t r1 vulkan 2560 1440; t r1 dx12 2560 1440; t r1 vulkan 3840 2160; t r1 dx12 3840 2160
t r2 dx12 3840 2160; t r2 vulkan 3840 2160; t r2 dx12 2560 1440; t r2 vulkan 2560 1440
