#!/usr/bin/env bash
# scout.sh, slot 2: opens storm_over_you and takes pictures of the places written into results/storm-game/scout.jsonl, to find a tree for run.sh's last part. No timing.
export B=/d/pulsar-builds; export J=$B/jobs/editor-fps O=$B/results/storm-game; cd $B/slots/2 || exit 1
go() { JOB_VULKAN=1 JOB_RT=1 JOB_KEPT=desert JOB_TAG=scout JOB_OUT=$(cygpath -m $O) JOB_PROJECT=D:/pulsar-builds/projects/storm-game/storm_over_you timeout -k 5 900 bash $J/runref.sh scout > $O/scout.txt 2>&1; echo "scout: exit $?"; }
export -f go; bash $B/locks/gpu.sh storm-place-for-a-tree bash -c go 2>&1 | grep -v '^\[lock'; echo "scout done $(date +%T)"
