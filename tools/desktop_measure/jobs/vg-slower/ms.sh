#!/usr/bin/env bash
# ms.sh warm (inside gpu.sh) | time (inside timing.sh + gpu.sh): one cull for all shadow faces, M against S, on the walk
J=/d/pulsar-builds/jobs/vg-slower; W=$J/runs-warm
[ $1 = warm ] && { rm -f $W/ms-ok; for b in walkM walkS; do SHOTS=shots-long.json bash $J/warm.sh $b $b 26 "VgCull Traverse (no poses): waited" || exit 1; done
  for x in "M-pics-a walkM" "S-pics-a walkS" "M-pics-b walkM"; do set -- $x; SHOTS=shots4.json bash $J/warm.sh $1 $2 26 || exit 1; done
  for d in walkM walkS M-pics-a S-pics-a M-pics-b; do l=$(ls -d $W/$d-* | tail -1)/log.txt; echo "$d: to cook: $(grep -o '[0-9]* to cook' $l); validation lines $(grep -ciE 'validation|wgpu error|panicked' $l); frames with MeshShadow: clusters $(grep '^FRAME' $l | grep -c 'MeshShadow: clusters'); errors:"; grep -E 'ERROR|WARN' $l | sed 's/^\[[^ ]* //' | sort | uniq -c | sort -rn | head -4; done
  l=$(ls -d $W/S-pics-a-* | tail -1)/log.txt; grep -qiE 'validation|wgpu error|panicked' $W/walkS-*/log.txt $l && { echo "S HAS VALIDATION ERRORS"; exit 1; }; grep '^FRAME' $l | grep -q 'MeshShadow: clusters' || { echo "S HAS NO MeshShadow: clusters"; exit 1; }; touch $W/ms-ok; exit; }
[ -e $W/ms-ok ] || { echo "not started once yet"; exit 1; }; export SHOTS=shots3.json; bash $J/round.sh q1 walkM:26 walkS:26 && bash $J/round.sh q2 walkS:26 walkM:26
