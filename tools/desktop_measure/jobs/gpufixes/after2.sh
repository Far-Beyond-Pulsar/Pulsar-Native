#!/usr/bin/env bash
# after2.sh <delay> <round> <program>, from slots/4: once the fixed build is kept, one acceptance program in full in its own GPU turn on DirectX 12
R=/d/pulsar-builds/results/gpufixes; until [ -e $R/accept/ready2 ]; do sleep 5; done; sleep $1
ROUND=$2 bash /d/pulsar-builds/locks/gpu.sh gpufixes bash $R/accept-run.sh fix2 dx12 $3 2>&1 | grep -v '^\[lock'
grep gpufixes /d/pulsar-builds/locks/history.log | tail -1
