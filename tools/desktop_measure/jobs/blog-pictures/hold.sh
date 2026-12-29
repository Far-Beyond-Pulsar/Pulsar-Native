#!/usr/bin/env bash
# hold.sh <project> <minutes> <tag> <build log>: through gpu.sh from slots/1. Leaves at once when that build has not finished.
grep -q 'Finished `release`' "$4" || { echo "build not finished, leaving the line"; exit 3; }
exec python D:/pulsar-builds/jobs/blog-pictures/ed.py hold "$1" "$2" "$3"
