#!/usr/bin/env bash
# r3.sh r3|x|maps: inside timing.sh + gpu.sh. Needs the shad22 builds
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept
for b in shad22 $([[ $1 = maps || $1 = move ]] && echo shad22maps mainmaps); do [ -f $K/vg-$b/commit.txt ] || { echo "$b is not built"; exit 1; }; done
grep -q 2719c5aad $K/vg-shad22/commit.txt || { echo "shad22 is the old one"; exit 1; }
case $1 in r3) bash $J/round.sh r3 main char full16 shad22 ;; x) bash $J/round.sh x1 shad22 main char && bash $J/round.sh x2 main char shad22 ;;
cells) [ -e $J/runs-warm/cells-ok ] || { echo "not started once yet"; exit 1; }; bash $J/round.sh y1 main shad22 cells && bash $J/round.sh y2 cells shad22 main ;;
move) export SHOTS=shots3.json; for b in mainwalk shad22walk; do [ -f $K/vg-$b/commit.txt ] || { echo "$b is not built"; exit 1; }; done; bash $J/warm.sh mainwalk mainwalk 22 && bash $J/warm.sh shad22walk shad22walk 22 "VgCull Traverse (no poses): waited" || exit 1; bash $J/round.sh m1 mainwalk shad22walk && bash $J/round.sh m2 shad22walk mainwalk ;;
maps) export SHOTS=shots2.json; bash $J/warm.sh mainmaps mainmaps 22 && bash $J/warm.sh shad22maps shad22maps 22 "VgCull Traverse (no poses): waited" || exit 1; bash $J/round.sh s1 mainmaps shad22maps && bash $J/round.sh s2 shad22maps mainmaps ;; esac
