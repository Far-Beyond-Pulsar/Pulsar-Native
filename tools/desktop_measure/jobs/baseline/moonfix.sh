#!/usr/bin/env bash
cd /d/pulsar-builds/slots/1; L=/d/pulsar-builds/locks; R=/d/pulsar-builds/results/baseline-efcfe2ee5
bash $L/build.sh desktop just render-regress-build voxel_flight > $R/../../logs/build-moonfix.log 2>&1 || { echo "build failed"; tail -20 $R/../../logs/build-moonfix.log; exit 1; }
bash $L/gpu.sh desktop just render-regress run voxel_flight --keep-frames --out D:/pulsar-builds/results/baseline-efcfe2ee5/moonfix > $R/moonfix.log 2>&1; echo "exit $?"
grep -E 'render_regress: ' $R/moonfix.log | cut -c1-150; ls $R/moonfix/voxel_flight_moon; grep -E 'CHUNKENGINE.*graph gpu' $R/moonfix/voxel_flight_moon/log.txt | cut -c1-200; grep -E '^\| (lit|temporal)' $R/moonfix/report.md
