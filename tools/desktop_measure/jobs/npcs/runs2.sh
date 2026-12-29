#!/usr/bin/env bash
# runs2.sh, inside timing.sh: the NPC benchmark, A2 D D A2 A2 D, 2000 NPCs, 600 frames, nothing else beside
B=/d/pulsar-builds; O=$B/results/npcs2; mkdir -p $O; LD=$(cygpath "$(rustc --print target-libdir)"); cd $B/slots/5/plugins/installed || exit 1; nvidia-smi --query-gpu=name,driver_version --format=csv,noheader; powershell -NoProfile -c "(Get-CimInstance Win32_Processor).Name"
i=0; for s in A2 D D A2 A2 D; do i=$((i+1)); o=$O/$i-$s.log; [ -e $o.ok ] && continue; echo "== run $i: $s ($(head -c 9 $B/kept/npcs-$s/commit.txt)) $(date +%T)"
  ( export NPCS_FRAMES_COUNTS=2000 PATH="$B/kept/npcs-$s:$LD:$PATH"; timeout -k 5 900 $B/kept/npcs-$s/npcs_frames.exe --ignored --nocapture ) > $o 2>&1; e=$?; [ $e = 0 ] && touch $o.ok; echo "exit $e"; done
