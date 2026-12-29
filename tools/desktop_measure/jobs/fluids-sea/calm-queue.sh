#!/usr/bin/env bash
# calm-queue.sh: e5fab3a4e: builds in slot 6, then runs calm.sh on the card
S=/d/pulsar-builds/fluids-sea; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/6
bash $L/build.sh fluid-sea bash $S/build-calm.sh && [ -e $S/bin/calm-ready ] || exit 1
bash $L/gpu.sh fluid-sea bash $S/calm.sh
