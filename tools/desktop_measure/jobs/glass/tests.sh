#!/usr/bin/env bash
# tests.sh <kept folder> <results folder>, inside gpu.sh: the kept GI tests on both APIs, one test at a time
B=/d/pulsar-builds; K=$B/kept/$1; O=$B/results/$2; LD=$(cygpath "$(rustc --print target-libdir)"); export HELIO_SHADER_HOT_RELOAD=0 PATH="$K:$LD:$PATH"; mkdir -p $O/cwd; cd $O/cwd || exit 1
for a in dx12 vulkan; do for e in $(cat $K/list.txt); do n=${e%-*}; o=$O/$a-$n.log; [ -e $o.ok ] && continue; t=$(date +%s); WGPU_BACKEND=$a timeout -k 5 2400 $K/$e --nocapture --test-threads=1 > $o 2>&1; r=$?; [ $r = 124 ] || touch $o.ok
  echo "$a $n: exit $r, $(( $(date +%s)-t )) s, $(grep -aE '^test result' $o)"; grep -aE '^test .*FAILED|^    [a-z_:]+$' $o | sort -u; done; done
