#!/usr/bin/env bash
# round3a.sh: step 1 for 4364fefde: the bar's white spots, main and the branch, camera standing from the first frame
B=/d/pulsar-builds; J=$B/jobs/dots; g() { ( cd $B/slots/3; LOCK_SINCE='2026-12-28 04:15:32' bash $B/locks/gpu.sh dots bash "$@" ) 2>&1 | grep -v '^\[lock'; }
( g $J/spots3.sh main; echo "main done $(date +%T)" ) & p=$!
bash $J/build3.sh branch 2>&1 | grep -v '^\[lock'; [ "$(head -c 9 $B/kept/dots-branch/commit.txt)" = 4364fefde ] || { echo "no build"; wait; exit 1; }
g $J/spots3.sh branch; echo "branch done $(date +%T)"; wait $p
