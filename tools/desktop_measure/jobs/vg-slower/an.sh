#!/usr/bin/env bash
# an.sh warm (inside gpu.sh; with pictures of 10,000 people) | time (inside timing.sh + gpu.sh): crowd shadow check, A N N A, no rays, by levels
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_RAYS=0 CROWD_FRAMES_DRAWN=levels; J=/d/pulsar-builds/jobs/vg-slower; mkdir -p $J/logs/an; bad=0; unset CROWD_FRAMES_DIR
run() { k=/d/pulsar-builds/kept/vg-tests-crowd$1-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1; o=$J/logs/an/$2.log; t=$(date +%s); (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 900 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "$2: exit $r, $(date -d @$t +%T) to $(date +%T), $(grep -c 'graphics card' $o) results, $(grep -m1 'ray queries' $o)"; [ $r = 0 ] || { bad=1; tail -15 $o; }; }
case $1 in warm) rm -f $J/runs-warm/an-ok; export CROWD_FRAMES_COUNTS=1000,10000; for v in Main2 N; do export CROWD_FRAMES_DIR=D:/pulsar-builds/jobs/vg-slower/abc-pictures/$v; run $v warm-$v; done; [ $bad = 0 ] && touch $J/runs-warm/an-ok ;;
time) [ -e $J/runs-warm/an-ok ] || { echo "not started once yet"; exit 1; }; export CROWD_FRAMES_COUNTS=1000,10000; r=${2:-1}; run Main2 $r-A1; run N $r-N1; run N $r-N2; run Main2 $r-A2 ;; esac; exit $bad
