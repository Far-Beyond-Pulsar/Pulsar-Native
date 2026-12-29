#!/usr/bin/env bash
# costs2.sh: what_a_wake_costs at 9fd8153b3, three times on each API in turns. Through timing.sh and gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; export RUN_IGNORED=1 RUN_LIMIT=300
for n in 1 2 3; do for b in vulkan dx12; do bash $S/run.sh sea2 fluids_render $b costs2-dump run-costs2-$b-$n what_a_wake_costs; done; done
