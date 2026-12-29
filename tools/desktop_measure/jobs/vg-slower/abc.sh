#!/usr/bin/env bash
# abc.sh rays|norays <pass> <A|B|C>...: inside timing.sh + gpu.sh. The moving crowd, 0, 1,000 and 10,000 people, by levels and by clusters
[ -e /d/pulsar-builds/jobs/vg-slower/runs-warm/abc-ok ] || { echo "not started once yet"; exit 1; }
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_COUNTS=0,1000,10000 CROWD_FRAMES_DRAWN=levels,clusters; J=/d/pulsar-builds/jobs/vg-slower; m=$1; p=$2; shift 2; unset CROWD_FRAMES_RAYS CROWD_FRAMES_DIR; [ $m = norays ] && export CROWD_FRAMES_RAYS=0; bad=0; mkdir -p $J/logs/abc
for v in "$@"; do k=/d/pulsar-builds/kept/vg-tests-crowd$v-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1; o=$J/logs/abc/$m-$p-$v.log; t=$(date +%s)
  (cd $d && PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 1200 $k/$e --ignored --nocapture) > $o 2>&1 < /dev/null; r=$?; echo "$m $p $v: exit $r, $(( $(date +%s) - t )) s, $(grep -c 'graphics card' $o) results"; [ $r = 0 ] || { bad=1; tail -5 $o; }; done; exit $bad
