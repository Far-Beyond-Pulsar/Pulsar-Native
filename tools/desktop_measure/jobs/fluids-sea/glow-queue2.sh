#!/usr/bin/env bash
# glow-queue2.sh: 5bb3b1888: builds once the daytime cloud programs are built and copied, runs glow.sh once their timings are done
S=/d/pulsar-builds/fluids-sea; L=/d/pulsar-builds/locks; until [ -e $S/day-built ]; do sleep 10; done
cd /d/pulsar-builds/slots/6 && bash $L/build.sh fluid-sea bash $S/build-glow.sh && [ -e $S/bin/glow-ready ] || exit 1
until [ -e $S/day-done ]; do sleep 10; done
LOCK_SINCE="2026-12-28 12:03:50" bash $L/gpu.sh fluid-sea bash $S/glow.sh
