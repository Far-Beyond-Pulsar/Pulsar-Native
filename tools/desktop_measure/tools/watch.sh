#!/usr/bin/env bash
# watch.sh <file:text>...: ends as soon as one of the texts is in its file for the first time (what was told already is kept in logs/watch.told)
T=/d/pulsar-builds/logs/watch.told; touch $T
while :; do for w in "$@"; do grep -qsF -- "$w" $T && continue; if grep -qsF -- "${w##*:}" "${w%:*}"; then echo "$w" >> $T; echo "there: $w"; exit 0; fi; done; sleep 10; done
