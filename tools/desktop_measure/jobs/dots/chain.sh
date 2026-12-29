#!/usr/bin/env bash
# chain.sh: once both sides are built, the pictures and tests one after the other, each its own GPU turn
B=/d/pulsar-builds; L=$B/locks; J=$B/jobs/dots; cd $B/slots/3
until [ -e $J/ready ]; do [ -e $J/failed ] && { echo "a build failed"; exit 1; }; sleep 10; done
for w in bounce bar cathedral awning; do bash $L/gpu.sh dots bash $J/pics.sh $w; echo "$w done $(date +%T)"; done
bash $L/gpu.sh dots bash $J/regress.sh branch; echo "all done $(date +%T)"
