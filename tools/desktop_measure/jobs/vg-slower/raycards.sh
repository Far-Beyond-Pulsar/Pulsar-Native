#!/usr/bin/env bash
# raycards.sh: inside gpu.sh. The ray cost of a forest, twice
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; k=/d/pulsar-builds/kept/vg-tests-raycards; IFS='|' read -r e d n < $k/list.txt || exit 1; cd $d; bad=0
for i in 1 2; do PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 1200 $k/$e what_a_forest --ignored --nocapture > $J/logs/raycards-$i.log 2>&1 < /dev/null; r=$?; echo "== run $i: exit $r"; cat $J/logs/raycards-$i.log; [ $r = 0 ] || bad=1; done; exit $bad
