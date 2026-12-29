#!/usr/bin/env bash
# knobs2.sh [round, default k2] [backwards]: inside timing.sh + gpu.sh. The second list of settings; kz is ka once more. kp is warmed by warmp.sh, here only if that has not run yet
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; grep -q bf515e74b $K/vg-knobs/commit.txt || { echo "knobs is not built"; exit 1; }
unset VG_STRESS_COMPUTE_EDGE VG_STRESS_COMPUTE_EDGE_LEAVES VGX_START VGX_STOCK VGX_ALL VGX_GROUPS VGX_OFF
d="VGX_START=6 VGX_STOCK=32 VGX_ALL=1"
declare -A E=([ka]="VGX_X=0" [kz]="VGX_X=0" [kc]="VGX_START=6 VGX_STOCK=32" [kd]="$d" [ke]="VGX_START=6 VGX_STOCK=32 VGX_GROUPS=1024" [kk]="VG_STRESS_COMPUTE_EDGE=8 VG_STRESS_COMPUTE_EDGE_LEAVES=4" [km]="VG_STRESS_COMPUTE_EDGE=16 VG_STRESS_COMPUTE_EDGE_LEAVES=4" [kn]="VG_STRESS_COMPUTE_EDGE=32 VG_STRESS_COMPUTE_EDGE_LEAVES=4" [kp]="VGX_START=6 VGX_STOCK=64 VGX_ALL=1" [kq]="$d VGX_GROUPS=1024" [kr]="$d VG_STRESS_COMPUTE_EDGE=8 VG_STRESS_COMPUTE_EDGE_LEAVES=4")
S="ka kc kd ke kk km kn kp kq kr kz"; l=${1:-k2}; [ "$2" = backwards ] && S=$(echo $S | tr ' ' '\n' | tac)
w() { [ -e $J/runs-warm/kp-ok ] || { env SHOTS=shots-long.json ${E[kp]} bash $J/warm.sh kp knobs 22 "VGX: VgCull Traverse (no poses) in use" && touch $J/runs-warm/kp-ok; }; }
[ "$1" = warm ] && { w; exit; }
[ -e $J/runs-warm/kp-ok ] || S=$(echo " $S " | tr '\n' ' ' | sed 's/ kp / /')
S=${LIST:-$S}; for s in $S; do env ${E[$s]} PROG=knobs bash $J/round.sh $l $s; grep -n -E '^VGX' $J/runs/$l-$s/log.txt | sed "s/^/$l $s line /"; done
