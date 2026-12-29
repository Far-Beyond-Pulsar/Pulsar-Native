#!/usr/bin/env bash
# costs.sh: what_a_wake_costs, three times on each API in turns. Through timing.sh and gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; export RUN_IGNORED=1 RUN_LIMIT=300
for n in 1 2 3; do for b in vulkan dx12; do bash $S/run.sh after fluids_render $b costs-dump run-costs-$b-$n what_a_wake_costs; done; done
