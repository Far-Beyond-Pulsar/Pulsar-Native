#!/usr/bin/env bash
# round2.sh: the branch at 839d72987 against main, step by step (coordinator, 28 Dec 10:38Z)
B=/d/pulsar-builds; L=$B/locks; J=$B/jobs/dots; g() { ( cd $B/slots/3; LOCK_SINCE='2026-12-28 04:15:32' bash $L/gpu.sh dots bash "$@" ) 2>&1 | grep -v '^\[lock'; }
bash $J/build2.sh branch || exit 1
( g $J/pics.sh awning branch; g $J/pics.sh bar branch; echo "awning and bar done $(date +%T)" ) & p=$!
bash $J/build2.sh main || { wait; exit 1; }
cd $B/slots/2 && git checkout -q --detach 839d72987 && git submodule sync -q --recursive && git submodule update --init --recursive -q; git log -1 --format='slot 2 back at %h'; wait $p
g $J/pics.sh cathedral; g $J/regress-nopvs.sh main; g $J/regress.sh branch; echo "cathedral and cases done $(date +%T)"
cd $B/slots/3; LOCK_SINCE='2026-12-28 04:15:32' bash $L/timing.sh dots bash $J/times.sh; echo "round 2 done $(date +%T)"
