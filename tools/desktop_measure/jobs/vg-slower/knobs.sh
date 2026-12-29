#!/usr/bin/env bash
# knobs.sh: inside timing.sh + gpu.sh. Twelve settings of one build: each warmed once untimed, then two rounds, the second backwards
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; grep -q bf515e74b $K/vg-knobs/commit.txt || { echo "knobs is not built"; exit 1; }
unset VG_STRESS_COMPUTE_EDGE VG_STRESS_COMPUTE_EDGE_LEAVES VGX_START VGX_STOCK VGX_ALL VGX_GROUPS VGX_OFF
declare -A E=([ka]="VGX_X=0" [kb]="VGX_START=6" [kc]="VGX_START=6 VGX_STOCK=32" [kd]="VGX_START=6 VGX_STOCK=32 VGX_ALL=1" [ke]="VGX_START=6 VGX_STOCK=32 VGX_GROUPS=1024" [kf]="VGX_START=6 VGX_STOCK=32 VGX_GROUPS=256" [kg]="VGX_OFF=flush" [kh]="VGX_OFF=longest,coarser,history,waves" [ki]="VG_STRESS_COMPUTE_EDGE=6 VG_STRESS_COMPUTE_EDGE_LEAVES=6" [kj]="VG_STRESS_COMPUTE_EDGE=8 VG_STRESS_COMPUTE_EDGE_LEAVES=8" [kk]="VG_STRESS_COMPUTE_EDGE=8 VG_STRESS_COMPUTE_EDGE_LEAVES=4" [kl]="VG_STRESS_COMPUTE_EDGE=4 VG_STRESS_COMPUTE_EDGE_LEAVES=8")
S="ka kb kc kd ke kf kj ki kk kl kg kh"; ok=""
for s in $S; do if env ${E[$s]} bash $J/warm.sh $s knobs 22 "VGX: VgCull Traverse (no poses) in use"; then ok="$ok $s"; else echo "$s: left out"; fi; done
run() { l=$1; shift; for s in "$@"; do env ${E[$s]} PROG=knobs bash $J/round.sh $l $s; grep -n -E '^VGX' $J/runs/$l-$s/log.txt | sed "s/^/$l $s line /"; done; }
run k1 $ok; run k2 $(echo $ok | tr ' ' '\n' | tac | tr '\n' ' ')
