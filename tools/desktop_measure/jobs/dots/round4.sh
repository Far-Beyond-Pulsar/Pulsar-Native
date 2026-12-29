#!/usr/bin/env bash
# round4.sh <bar|rest|times>: the runs that decide 6803e49b2. bar: build, then the bar's white spots. rest: awning, cathedral and render-regress, right behind it. times: main and the branch in turns.
B=/d/pulsar-builds; J=$B/jobs/dots; O=$B/results/dots; M=$O/spots-6803e49b2; g() { ( cd $B/slots/3; bash $B/locks/gpu.sh dots bash "$@" ) 2>&1 | grep -v '^\[lock'; }
built() { [ "$(head -c 9 $B/kept/dots-branch/commit.txt 2>/dev/null)" = 6803e49b2 ]; }
case $1 in
bar) built || bash $J/build3.sh branch 2>&1 | grep -v '^\[lock'; built || { touch $O/6803-stop; echo "no build"; exit 1; }; export LOCK_SINCE='2026-12-28 04:15:32'; g $J/spots3.sh branch;;
rest) until built; do [ -e $O/6803-stop ] && exit 1; sleep 5; done; export LOCK_SINCE='2026-12-28 04:15:33'; g $J/rest4.sh;;
times) until [ -e $O/6803-rest ]; do [ -e $O/6803-stop ] && exit 1; sleep 10; done; cd $B/slots/3; LOCK_SINCE='2026-12-28 04:15:34' bash $B/locks/timing.sh dots bash $J/times.sh 2>&1 | grep -vE '^\[lock';;
esac
