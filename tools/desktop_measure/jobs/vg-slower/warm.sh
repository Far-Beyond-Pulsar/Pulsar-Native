#!/usr/bin/env bash
# warm.sh <folder name> <program> <set> [line to wait for]: starts the program once untimed; up to 3 times until its log has the line. Call it inside gpu.sh
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; n=$1; p=$2; w=$4; bash $J/cache.sh $3 || exit 1
for i in 1 2 3; do o=$J/runs-warm/$n-$i; mkdir -p $o
  RUST_LOG="error,helio::compile=info" HELIO_VG_PROFILE=1 VG_STRESS_CAPTURE=$(cygpath -m $o) VG_STRESS_SHOTS=D:/pulsar-builds/jobs/vg-slower/${SHOTS:-shots.json} VG_STRESS_CAPTURE_WAIT_MIN=5 timeout 600 /d/pulsar-builds/kept/vg-$p/vg_stress.exe > $o/log.txt 2>&1; r=$?
  echo "warm $n start $i: exit $r; $(grep -E 'VgCull.*waited' $o/log.txt | sed 's/.*compile\] //' | tr '\n' ';') $(grep -E '^VGX' $o/log.txt | tr '\n' ';')"
  [ $r = 0 ] || exit 1; [ -z "$w" ] && exit 0; grep -qF "$w" $o/log.txt && exit 0
done; echo "warm $n: NEVER SAW $w"; exit 1
