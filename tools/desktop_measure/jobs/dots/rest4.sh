#!/usr/bin/env bash
# rest4.sh, inside gpu.sh, after the bar's runs: only if the bar is clean
B=/d/pulsar-builds; J=$B/jobs/dots; O=$B/results/dots; M=$O/spots-6803e49b2; h=$(cat $M/normal-{60,200,600}.txt | sort -rn | head -1); v=$(cat $M/view250-{60,200,600}.txt | sort -rn | head -1)
[ -n "$h" ] && [ -n "$v" ] && awk -v h=$h -v v=$v 'BEGIN{exit !(h<=0.5 && v<=50)}' || { touch $O/6803-stop; echo "the bar isn't clean (normal $h, view 250 $v): stopped"; exit 1; }
echo "the bar is clean (normal $h, view 250 $v)"; touch $O/6803-rest; t() { [ -e $B/results/dots/gitests-6803e49b2/built ] && bash $J/gitests.sh run; }
for i in $(seq 60); do [ -e $B/results/dots/gitests-6803e49b2/built ] || [ -e $B/results/dots/gitests-6803e49b2/nobuild ] && break; sleep 2; done; t
bash $J/pics.sh awning branch; t; bash $J/pics.sh cathedral branch; t; bash $J/regress.sh branch 6803e49b2; t; echo "rest done $(date +%T)"
