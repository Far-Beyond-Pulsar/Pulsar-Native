#!/usr/bin/env bash
# TEMPORARY. debugger_runs.sh <runs>: the terrain zone tests under the debugger, all runs, and how many it stopped in.
runner="$(cygpath -w "$(command -v python)") $(cygpath -w "$PWD/plugins/installed/tests/temporary/under_debugger.py")"
caught=0
for i in $(seq 1 "$1"); do log=$JOB_OUT/debugger-$i.log
  CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER="$runner" just test-crate-release installed_plugins --no-fail-fast --test integration -- --nocapture --test-threads=1 voxel_zones:: > "$log" 2>&1
  why=$(grep -aE '^HEAP\[|^Last event' "$log" | cut -c1-160 | tr '\n' ' ')
  echo "$(date -u +%T) run $i: $(grep -a '^test result' "$log") $why"
  grep -aq '^test result: ok' "$log" || caught=$((caught + 1))
done
echo "$caught of $1 runs did not pass"; [ $caught = 0 ]
