#!/usr/bin/env bash
# pacerun.sh <run>...: each <A|B>-<plain|planet>-<dx12|vulkan>-front-<n>[-fps60], from slots/2; inside one timing.sh, each run through gpu.sh; a finished run is never repeated
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; mkdir -p $J/pace $J/present/logs; cd /d/pulsar-builds/slots/2
for t in "$@"; do [ ! -e $J/pace/$t.done ] || continue; export JOB_FPS= JOB_VULKAN= JOB_SCENE=plain JOB_LEVEL= JOB_DARK=1 JOB_RT=1 JOB_KEPT=${t%%-*} JOB_TAG=$t JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project
  case $t in *-fps60) JOB_FPS=60 ;; esac; case $t in *-vulkan-*) JOB_VULKAN=1 ;; esac
  case $t in *-planet-*) JOB_SCENE=planet JOB_LEVEL=scene/default.level JOB_PROJECT=D:/pulsar-builds/projects/voxel_planet ;; esac
  case $t in *-desert-*) JOB_SCENE=desert JOB_LEVEL=scene/default.level JOB_PROJECT=D:/pulsar-builds/projects/fog/voxel_red_desert ;; esac
  export JOB_DIRECT=; case $t in *-litres-*) JOB_SCENE=lit JOB_DIRECT=resampled ;; *-litana-*) JOB_SCENE=lit JOB_DIRECT=analytic ;; esac
  case $t in *-lit-*) JOB_SCENE=lit ;; *-curtains-*) JOB_SCENE=curtains ;; *-lens-*) JOB_SCENE=lens ;; esac
  bash $L/gpu.sh editor-fps bash $J/pacein.sh > $J/present/logs/$t.log 2>&1; r=$?; [ -e $J/raw/pace-$t.json ] && [ $r = 0 ] && touch $J/pace/$t.done
  echo "$t: exit $r $(date +%T) $(grep -h 'PACE' $J/present/logs/$t.log | cut -c1-170 | tr '\n' ';')"; done
