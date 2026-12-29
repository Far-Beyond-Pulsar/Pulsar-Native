#!/usr/bin/env bash
# cellswarm.sh: inside gpu.sh, untimed: main, shad22 and cells once each before their timing
J=/d/pulsar-builds/jobs/vg-slower; SHOTS=shots-long.json bash $J/warm.sh cells cells 25 "VgCull Traverse (no poses): waited" && touch $J/runs-warm/cells-ok
