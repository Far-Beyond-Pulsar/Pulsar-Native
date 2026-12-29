#!/usr/bin/env bash
# Out of the line since 28 Dec 19:41: 2de6caad3 will not ship. The thread sends a new commit and test.
exit 1
# both.sh, from slots/3: the clouds' three timings, then, only if they all ran, the networks' check once
B=/d/pulsar-builds; export LOCK_SINCE='2026-12-28 18:58:34'
bash $B/locks/timing.sh dots bash $B/jobs/clouds/run2.sh times 2>&1 | grep -v '^\[lock'; [ ${PIPESTATUS[0]} = 0 ] || { echo "the timings failed, no check"; exit 1; }
grep -q '^test result: ok. 1 passed' $B/results/clouds2/times-3.txt || { echo "the timings didn't pass, no check"; exit 1; }
bash $B/locks/timing.sh dots bash $B/jobs/clouds/run2.sh check 2>&1 | grep -v '^\[lock'
