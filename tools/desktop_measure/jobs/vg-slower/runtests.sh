#!/usr/bin/env bash
# runtests.sh <kept folder> <log folder>: every test program, inside gpu.sh. One log each and a summary.
k=$1; o=$2; mkdir -p $o; export PATH="$k:$PATH"; bad=0; : > $o/summary.txt
while IFS='|' read -r e d n; do (cd "$d" && CARGO_MANIFEST_DIR="$d" timeout 1200 $k/$e) > $o/$e.log 2>&1 < /dev/null; r=$?
  echo "$(basename $d)/$n: exit $r, $(grep '^test result' $o/$e.log | tail -1)" | tee -a $o/summary.txt; [ $r = 0 ] || { bad=1; grep -E '^test .*FAILED' $o/$e.log | sed 's/^/    /' | tee -a $o/summary.txt; }; done < $k/list.txt
echo "tests done, bad=$bad"; exit $bad
