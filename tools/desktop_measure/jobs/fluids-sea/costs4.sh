#!/usr/bin/env bash
# costs4.sh: in one quiet moment: costs3.sh (the wake timing at 9fd8153b3), then what_smoke_costs at 9b6e57f07, three times on each API in turns. Through timing.sh and gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; bash $S/costs3.sh
export RUN_IGNORED=1 RUN_LIMIT=600
for n in 1 2 3; do for b in vulkan dx12; do bash $S/run.sh lit fluids_render $b smoke-costs-dump run-smokecosts-$b-$n what_smoke_costs; done; done
