#!/usr/bin/env bash
# run.sh <name> <BASE|NEW> <default|limit> <frames> [pictures], inside gpu.sh; or run.sh skinned NEW: one run, its whole text in results/crowd/<name>.txt
B=/d/pulsar-builds; n=$1 s=$2 l=$3 f=$4 p=$5; O=$B/results/crowd; K=$B/kept/crowd-$s; cd $B/slots/2/plugins/installed || exit 1; [ "$l" = default ] || [ -z "$l" ] || export CROWD_FRAMES_RAYS="skinned_refit_triangles=$l"
[ -z "$p" ] || { rm -rf $O/$n; mkdir -p $O/$n; export CROWD_FRAMES_PICTURES=$p CROWD_FRAMES_DIR=$(cygpath -m $O/$n); }
export HELIO_SHADER_HOT_RELOAD=0 CARGO_MANIFEST_DIR=$(cygpath -m $PWD) PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" CROWD_FRAMES_COUNTS=10000 CROWD_FRAMES_FRAMES=$f; t=$(date +%s)
{ echo "$n: $s $(head -1 $K/commit.txt), limit ${l:-none}, $(date '+%F %T'), RTX 4090, Parsec connected"; nvidia-smi --query-gpu=driver_version,clocks.gr,temperature.gpu,utilization.gpu,memory.used --format=csv,noheader; } > $O/$n.txt
if [ $n = skinned ]; then timeout -k 5 900 $K/skinned_frames.exe --nocapture --test-threads 1; else timeout -k 5 900 $K/crowd_frames.exe --ignored --nocapture --test-threads 1; fi >> $O/$n.txt 2>&1; r=$?
nvidia-smi --query-gpu=driver_version,clocks.gr,temperature.gpu,utilization.gpu,memory.used --format=csv,noheader >> $O/$n.txt; echo "exit $r" >> $O/$n.txt; echo "$n: exit $r, $(( $(date +%s)-t )) s, pictures $(ls $O/$n 2>/dev/null | wc -l), problems: $(grep -ciE 'panick|validation error|wgpu error|device lost' $O/$n.txt)"
