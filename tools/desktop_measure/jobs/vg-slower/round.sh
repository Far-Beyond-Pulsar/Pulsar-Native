#!/usr/bin/env bash
# round.sh <label> <build[:set]>...: one capture of each build; run it as timing.sh vg-slower gpu.sh vg-slower round.sh ...
J=/d/pulsar-builds/jobs/vg-slower; l=$1; shift; bad=0
for b in "$@"; do n=${b%%:*}; [ $n = char0 ] && [ $l != r1 ] && { echo "$l char0: left out"; continue; }; case $b in *:*) c=${b#*:} ;; main|char0|char|shad22|*maps|*walk|k[a-z]|w[asd]) c=22 ;; full16) c=23g16 ;; cells) c=25 ;; shad16) c=24 ;; *) c=23 ;; esac
  o=$J/runs/$l-$n; [ $b = $n ] || o=$o@$c; bash $J/cache.sh $c || { bad=1; continue; }; mkdir -p $o; t=$(date +%s)
  before=$(ls -l --time-style=full-iso $J/cache/$c/*.vgeo | md5sum)
  HELIO_VG_PROFILE=1 VG_STRESS_CAPTURE=$(cygpath -m $o) VG_STRESS_SHOTS=D:/pulsar-builds/jobs/vg-slower/${SHOTS:-shots.json} VG_STRESS_CAPTURE_WAIT_MIN=5 \
    timeout 900 /d/pulsar-builds/kept/vg-${PROG:-$n}/vg_stress.exe > $o/log.txt 2>&1; r=$?
  [ "$before" = "$(ls -l --time-style=full-iso $J/cache/$c/*.vgeo | md5sum)" ] || { echo "$l $b: THE COOK FILES CHANGED DURING THE RUN"; bad=1; }
  echo "$l $b: exit $r, $(( $(date +%s) - t )) s, $(ls $o/*.json 2>/dev/null | wc -l) json"; [ $r = 0 ] && ls $o/*.json > /dev/null 2>&1 || { echo "$l: stopped at $b"; tail -5 $o/log.txt; exit 1; }
  grep -E 'WARNING|panicked|rror' $o/log.txt | sort | uniq -c | sort -rn | head -3
done; exit $bad
