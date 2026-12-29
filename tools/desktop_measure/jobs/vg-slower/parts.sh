#!/usr/bin/env bash
# parts.sh warm (inside gpu.sh) | time (inside timing.sh + gpu.sh): where the shadow map drawing goes while the camera walks
export SHOTS=shots3.json; J=/d/pulsar-builds/jobs/vg-slower; grep -q 1a7f0fac9 /d/pulsar-builds/kept/vg-partswalk/commit.txt || { echo "partswalk is not built"; exit 1; }
unset VG_STRESS_COMPUTE_EDGE VG_STRESS_COMPUTE_EDGE_LEAVES VGX_START VGX_STOCK VGX_ALL VGX_GROUPS VGX_OFF
declare -A E=([wa]="VGX_X=0" [ws]="VGX_OFF=shadowdraw" [wd]="VGX_START=6 VGX_STOCK=32 VGX_ALL=1")
[ $1 = warm ] && { for s in wa ws wd; do env ${E[$s]} bash $J/warm.sh $s partswalk 22 "VGX: VgCull Traverse (no poses) in use" || exit 1; done; touch $J/runs-warm/parts-ok; exit; }
[ -e $J/runs-warm/parts-ok ] || { echo "not warmed"; exit 1; }
for x in "p1 wa" "p1 ws" "p1 wd" "p2 wd" "p2 ws" "p2 wa"; do set -- $x; env ${E[$2]} PROG=partswalk bash $J/round.sh $1 $2; grep -E '^VGX' $J/runs/$1-$2/log.txt | sort -u | grep -v calls | sed "s/^/$1 $2 /"; echo "$1 $2 $(grep 'calls drew' $J/runs/$1-$2/log.txt | tail -1)"; done
