#!/usr/bin/env bash
# inside gpu.sh, no build: gives the turn back at once while my build job still changes the checkout
[ -f /d/pulsar-builds/jobs/packages-grids/work/ready ] || { echo "not ready: my build job is not done"; exit 75; }
PG_EDITOR=editor4 exec timeout 600 python -X utf8 D:/pulsar-builds/jobs/packages-grids/ed.py look
