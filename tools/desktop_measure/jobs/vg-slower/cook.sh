#!/usr/bin/env bash
# cook.sh <set> <build>: run through build.sh (it is CPU work). 22 char0 | 23 full | 23g16 full16
J=/d/pulsar-builds/jobs/vg-slower; bash $J/stddll.sh; bash $J/cache.sh $1 || exit 1; t=$(date +%s)
export VG_STRESS_COOK_THREADS=16 VG_STRESS_COOK_MEM_GB=${COOK_GB:-14}
/d/pulsar-builds/kept/vg-$2/vg_stress.exe --prepare > $J/logs/cook-$1.log 2>&1; r=$?
echo "cook $1 by $2: exit $r, $(( $(date +%s) - t )) s, $(ls $J/cache/$1/*.vgeo 2>/dev/null | wc -l) vgeo files, $(du -cb $J/cache/$1/*.vgeo 2>/dev/null | tail -1 | cut -f1) bytes"; tail -3 $J/logs/cook-$1.log; exit $r
