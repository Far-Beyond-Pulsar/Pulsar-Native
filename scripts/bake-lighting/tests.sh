#!/usr/bin/env bash
# tests.sh tests|plugins [name...] : inside locks/gpu.sh, from the slot: the kept test programs, one at a time, ten minutes each at most
what=$1; shift; B=D:/pulsar-builds; J=$B/jobs/bake-lighting
python $J/run-tests.py $J/results/build-$what-run.log "$(cygpath -m "$PWD")" $B/kept/bake-lighting-$what vulkan $J/results/$what "$@"
