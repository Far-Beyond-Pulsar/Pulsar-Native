#!/usr/bin/env bash
# wait.sh <ready file> <script> [args]: when the build is there, takes the card for the script
for i in $(seq 2400); do [ -e "$1" ] && break; [ -e /d/pulsar-builds/fluids-sea/build-failed ] && { echo "build failed"; exit 1; }; sleep 5; done; [ -e "$1" ] || { echo "never built"; exit 1; }
shift; cd /d/pulsar-builds/slots/6 && exec bash /d/pulsar-builds/locks/gpu.sh fluid-sea bash "$@"
