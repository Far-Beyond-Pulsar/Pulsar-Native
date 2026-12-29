#!/usr/bin/env bash
# rules-costs.sh: the cloud passes in one view, sky c7b3f5d (clouds-after) against 9094fff (clouds-before), in turns. Through timing.sh and gpu.sh
S=/d/pulsar-builds/fluids-sea; export RUN_LIMIT=300; n=0
[ -e $S/bin/clouds-ready ] || { echo "the cloud programs are not built yet"; exit 9; }
for api in vulkan dx12; do for v in clouds-after clouds-before clouds-before clouds-after clouds-after clouds-before clouds-before clouds-after; do n=$((n+1)); bash $S/run.sh $v cloud_costs $api rules-costs-$v-$api run-cloudcosts-$api-$n-$v > /dev/null; echo "$n $api $v $(grep -E '^COST' $S/logs/run-cloudcosts-$api-$n-$v.log | grep -E 'all|[Cc]loud' | sed 's/^COST //' | tr '\n' ';') $(grep -E '^exit' $S/logs/run-cloudcosts-$api-$n-$v.log)"; done; done
