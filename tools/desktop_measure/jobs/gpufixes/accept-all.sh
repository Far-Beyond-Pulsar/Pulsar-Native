#!/usr/bin/env bash
# accept-all.sh, from slots/4: after the build, every acceptance run queued for the card, each with its own turn
L=/d/pulsar-builds/locks; R=/d/pulsar-builds/results/gpufixes; q() { n=$1; shift; bash $L/gpu.sh gpufixes "$@" > $R/accept/run-$n.txt 2>&1 & sleep 3; }
q 1 bash $R/accept-run.sh fix dx12 render_acceptance
q 2 bash $R/accept-run.sh fix dx12 virtual_geometry_acceptance
q 3 bash $R/accept-run.sh fix dx12 impostor_acceptance
q 4 bash $R/accept-rounds.sh 2
q 5 bash $R/accept-rounds.sh 3
q 6 bash $R/accept-run.sh fix vulkan render_acceptance
wait; grep -v '^\[lock\]' $R/accept/run-*.txt
