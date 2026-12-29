#!/usr/bin/env bash
# bake-run.sh <tests|cathedral> <dx12|vulkan>, inside gpu.sh: Plugin_Bake pull request 9
B=/d/pulsar-builds; R=$B/results/gpufixes/bake; K=$B/kept/gpufixes-bake; LD=$(cygpath "$(cd $B/slots/4 && rustc --print target-libdir)"); a=$2; export WGPU_BACKEND=$a
stamp() { perl -MTime::HiRes=time -ne 'BEGIN{$|=1;$s=time} printf "%8.3f %s", time-$s, $_'; }
if [ $1 = tests ]; then cd $B/slots/4/plugins/vendor/bake; mkdir -p $R/tests
  for x in $K/tests/*.exe; do n=$(basename $x .exe); o=$R/tests/$n-$a.log; s=$(date +%s%N); PATH="$K/tests:$LD:$PATH" RUST_LOG=info timeout -k 5 900 $x --nocapture --test-threads=1 > $o 2>&1; r=$?
    echo "$n $a: exit $r, $(( ($(date +%s%N)-s)/1000000 )) ms | $(grep -a '^test result' $o | cut -c1-80) | $(grep -aoE 'adapter [A-Za-z0-9]+' $o | sort | uniq -c | tr '\n' ' ')"; grep -aE "^thread '.*panicked" -A3 $o | cut -c1-300; done; exit; fi
export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info HELIO_CAPTURE_TIMINGS=1 HELIO_WINDOW_WIDTH=1920 HELIO_WINDOW_HEIGHT=1080 HELIO_STILL=1 HELIO_CAPTURE_FRAME=600 HELIO_CAPTURE_FRAMES=1
one() { # <name> <folder of the build> <bake cache: none|old|keep>
  w=$R/cathedral-$a/$1; mkdir -p $w; cd $w; case $3 in none) rm -rf bake_cache;; old) rm -rf bake_cache; cp -r $B/kept/dots-main-pvs/bake_cache .; ls -la --time-style=full-iso bake_cache | tail -1;; esac
  s=$(date +%s); HELIO_CAPTURE=$(cygpath -m $w/f.png) PATH="$2:$LD:$PATH" timeout -k 5 600 $2/indoor_cathedral_gi.exe 2>&1 | stamp > $w/log.txt; echo "cathedral $a $1: $(( $(date +%s)-s )) s, picture $([ -s f.png ] && echo saved || echo MISSING)"
  grep -aiE 'helio_bake|stale|version|panicked|meshes[.]batches' $w/log.txt | cut -c1-200; ls -la --time-style=full-iso bake_cache 2>/dev/null | tail -1; }
if [ $1 = second ]; then w=$R/cathedral-$a/pvs-second-start-v5; rm -rf $w; mkdir -p $w; cp -r $R/cathedral-$a/pvs-old-cache/bake_cache $w/bake_cache; one pvs-second-start-v5 $K/pvs keep; exit; fi
one pvs-old-cache $K/pvs old; cp -r $R/cathedral-$a/pvs-old-cache/bake_cache $R/cathedral-$a/cache-new 2>/dev/null
mkdir -p $R/cathedral-$a/pvs-second-start; rm -rf $R/cathedral-$a/pvs-second-start/bake_cache; cp -r $R/cathedral-$a/cache-new $R/cathedral-$a/pvs-second-start/bake_cache; one pvs-second-start $K/pvs keep; one nopvs $K/nopvs none; one nopvs-again $K/nopvs none
[ $a = dx12 ] && [ ! -s $R/cathedral-dx12/old-build/f.png ] && one old-build $B/kept/dots-main-pvs old; true
