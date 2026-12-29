#!/usr/bin/env bash
# again.sh <chain>: the jobs taken up again on 29 December at 16:30, in the order the coordinator gave. Each writes its output to logs/again/<name>.txt; a chain waits for the text of the one before.
A=/d/pulsar-builds/logs/again; J=/d/pulsar-builds/jobs; w() { until grep -qs "^$2" $A/$1.txt; do sleep 15; done; }
case $1 in
  glass) bash $J/lights93/glass3.sh $A/none > $A/glass.txt 2>&1; w clouds 'clouds 4 done'; bash $J/g-buffer/time2.sh $A/glass.txt > $A/gb2.txt 2>&1; w sea 'sea done'; bash $J/crowd/smooth2.sh $A/glass.txt $A/gb2.txt > $A/crowd.txt 2>&1 ;;
  clouds) bash $J/cloud-pictures/cost4.sh > $A/clouds.txt 2>&1 ;;
  voxel) ( export LOCK_SINCE='2026-12-29 15:17:33'; bash $J/voxel-hardware/run.sh > $A/voxel.txt 2>&1; bash $J/voxel-hardware/wet.sh > $A/wet.txt 2>&1 ); w clouds 'clouds 4 done'; bash $J/new-tsr/run.sh > $A/tsr.txt 2>&1; bash $J/g-buffer/tests.sh > $A/gbtests.txt 2>&1 ;;
  scout) w tsr 'new tsr done'; bash $J/storm-game/scout.sh > $A/scout.txt 2>&1 ;;
  storm) bash $J/storm-game/run.sh > $A/storm.txt 2>&1; touch /d/pulsar-builds/logs/storm-game.done ;;
  mist) w storm 'storm game done'; bash $J/weather/main2.sh > $A/sea.txt 2>&1 ;;
  bounced) bash $J/bounced/merged.sh "$A/sea.txt:sea done" > $A/bounced.txt 2>&1 ;;
esac; echo "$1 chain done"
