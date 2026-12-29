#!/usr/bin/env bash
# the one combined session, inside build.sh: the 20 minutes start when the build slot is taken
export PG_START=$(date +%s) PG_EDITOR=editor3
exec timeout 1200 bash /d/pulsar-builds/locks/gpu.sh packages-grids python -X utf8 D:/pulsar-builds/jobs/packages-grids/ed.py second
