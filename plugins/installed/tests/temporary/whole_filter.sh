#!/usr/bin/env bash
# TEMPORARY. whole_filter.sh <runs>: `zones voxel` in one process, until the rocks test stood still or a test failed.
# In $JOB_OUT: a log per run, every thread's stack while it stood still, and what else ran on the PC.
locks=$QUEUE_BASE/locks; [ -d "$locks" ] || locks=/d/pulsar-builds/locks
( while :; do echo "$(date -u +%T) $(cat $locks/build*.lock/owner $locks/gpu*/owner 2>/dev/null | cut -d' ' -f1 | tr '\n' ' ')"; sleep 5; done > "$JOB_OUT/others.txt" ) &
typeperf '\Processor(_Total)\% Processor Time' '\PhysicalDisk(_Total)\Avg. Disk Queue Length' '\Memory\Available MBytes' -si 2 > "$JOB_OUT/pc.txt" 2>&1 &
trap 'kill $(jobs -p) 2>/dev/null' EXIT
for i in $(seq 1 "$1"); do log=$JOB_OUT/whole-$i.log
  just test-crate-release installed_plugins --no-fail-fast --test integration -- --nocapture --test-threads=1 zones voxel > "$log" 2>&1
  echo "$(date -u +%T) run $i: $(grep -a '^test result' "$log")"
  grep -aE '^error|EXPERIMENT|^never ' "$log" | cut -c1-400 | head
  grep -aq 'EXPERIMENT stood still' "$log" && exit 1
  grep -aq '^test result: ok' "$log" || exit 1
done
