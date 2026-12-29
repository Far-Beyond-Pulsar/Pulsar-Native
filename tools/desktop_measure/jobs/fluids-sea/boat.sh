#!/usr/bin/env bash
# boat.sh: a_boat_leaves_a_wake_on_the_sea of e5fab3a4e alone, 8 times on Vulkan, 4 on DX12. Started by calm.sh. No test is changed
S=/d/pulsar-builds/fluids-sea; export RUN_LIMIT=300
go() { bash $S/run.sh calm fluids_render $1 boat/$1-$2 run-boat-$1-$2 a_boat_leaves_a_wake_on_the_sea > /dev/null; echo "boat $1 $2: $(grep -E 'waves cover|of the sea far|test result' $S/logs/run-boat-$1-$2.log | cut -c1-90 | tr '\n' ';')"; }
for n in 1 2 3 4 5 6 7 8; do go vulkan $n; done; for n in 1 2 3 4; do go dx12 $n; done
