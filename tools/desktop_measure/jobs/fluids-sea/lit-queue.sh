#!/usr/bin/env bash
# lit-queue.sh: 9b6e57f07: builds in slot 6, then runs lit.sh on the card
S=/d/pulsar-builds/fluids-sea; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/6
bash $L/build.sh fluid-sea bash $S/build-lit.sh && [ -e $S/bin/lit-ready ] || exit 1
bash $L/gpu.sh fluid-sea bash $S/lit.sh
