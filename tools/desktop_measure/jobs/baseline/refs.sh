#!/usr/bin/env bash
# refs.sh: from slots/3. New reference pictures of main with their noise (3 runs per case), stored in this checkout only, not pushed.
cd /d/pulsar-builds/slots/3; R=/d/pulsar-builds/results/baseline-efcfe2ee5; L=/d/pulsar-builds/locks
C=$(sed -n 's/^| \([a-z0-9_]*\) | \(FAIL\|pass\) |.*/\1/p' $R/regress-1/out/report.md | grep -v -x voxel_flight_moon); echo "$C" | wc -l
bash $L/build.sh reference-pictures-of-main just render-regress-build > $L/../logs/build-regress-refs.log 2>&1 || { echo "build failed"; exit 1; }
bash $L/timing.sh reference-pictures-of-main bash $L/gpu.sh reference-pictures-of-main just render-regress bless $C --exact --keep-frames --env HELIO_CAPTURE_TIMINGS=1 --out D:/pulsar-builds/results/baseline-efcfe2ee5/bless > $R/bless.log 2>&1; r=$?
grep -E 'render_regress: .*(refus|disagree|error|Error)|timing\]|quiet\]' $R/bless.log | cut -c1-250; tail -4 $R/bless.log | cut -c1-250; git submodule foreach -q 'n=$(git status --short | wc -l); [ $n = 0 ] || echo "$sm_path $n files"'; exit $r
