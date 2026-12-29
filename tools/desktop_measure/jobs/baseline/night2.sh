#!/usr/bin/env bash
# night2.sh, from slots/3: the timed blocks on the lit levels, then all again in the opposite order
J=/d/pulsar-builds/jobs/baseline; L=/d/pulsar-builds/locks
t() { bash $L/timing.sh desktop bash $J/levels.sh "$@" > /d/pulsar-builds/logs/levels-$1-$2-$4.log 2>&1; echo "== $*: exit $?"; grep -E 'exit [0-9]|Parsec connected|NOT QUIET|interruptions' /d/pulsar-builds/logs/levels-$1-$2-$4.log | cut -c1-420; }
for b in "$@"; do t $b; done
