#!/usr/bin/env bash
# crowd22.sh: inside gpu.sh. The crowd at shad22, without rays and with
export HELIO_SHADER_HOT_RELOAD=0 CROWD_FRAMES_COUNTS=1000,10000 CROWD_FRAMES_DRAWN=levels,clusters,levels,clusters,levels,clusters; J=/d/pulsar-builds/jobs/vg-slower; k=/d/pulsar-builds/kept/vg-tests-shad22-crowd; IFS='|' read -r e d n < $k/list.txt || exit 1; cd $d; bad=0
run() { o=$J/crowd22-$1; mkdir -p $o; shift; echo "== $o $*"; env "$@" CROWD_FRAMES_DIR=$(cygpath -m $o) PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 2400 $k/$e --ignored --nocapture > $o/log.txt 2>&1 < /dev/null; r=$?; echo "exit $r"; [ $r = 0 ] || bad=1; cat $o/log.txt; }
case ${1:-norays} in norays) run norays CROWD_FRAMES_RAYS=0 ;; rays) run rays X=0 ;; esac; exit $bad
