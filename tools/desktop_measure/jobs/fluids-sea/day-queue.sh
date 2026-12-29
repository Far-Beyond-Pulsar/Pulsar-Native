#!/usr/bin/env bash
# day-queue.sh: the daytime cloud timings. Builds in the place of the 5bb3b1888 build (13:28:02) and times in the place of the wake's repeat (12:52:28),
# both my own and both stopped while they waited. day-done tells the other scripts that they may go on
S=/d/pulsar-builds/fluids-sea; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/6; trap 'touch $S/day-done' EXIT
LOCK_SINCE="2026-12-28 13:28:02" bash $L/build.sh fluid-sea bash $S/build-day.sh; [ -e $S/bin/day-ready ] || { touch $S/day-built; echo "no build"; exit 1; }
touch $S/day-built
LOCK_SINCE="2026-12-28 12:52:28" bash $L/timing.sh fluid-sea bash $L/gpu.sh fluid-sea bash $S/day-costs.sh
