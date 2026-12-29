#!/usr/bin/env bash
# moon.sh: from slots/1. voxel_flight_moon alone, twice, each at most 6 minutes: does the hang repeat?
cd /d/pulsar-builds/slots/1; L=/d/pulsar-builds/locks; O=D:/pulsar-builds/results/baseline-efcfe2ee5/moon
for i in 1 2; do bash $L/gpu.sh desktop timeout -k 5 360 just render-regress run voxel_flight_moon --exact --keep-frames --out $O-$i > /d/pulsar-builds/results/baseline-efcfe2ee5/moon-$i.log 2>&1; r=$?
  if [ $r = 124 ]; then echo "moon $i: HANGS"; pwsh -NoProfile -c 'Get-Process voxel_flight,render_regress -ErrorAction Ignore | Where-Object Path -like "D:\pulsar-builds\*" | Stop-Process -Force'; else echo "moon $i: exit $r $(tail -1 /d/pulsar-builds/results/baseline-efcfe2ee5/moon-$i.log | cut -c1-120)"; fi; done
