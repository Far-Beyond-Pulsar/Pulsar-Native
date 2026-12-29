#!/usr/bin/env bash
# bench.sh <name> <vulkan|dx12> <width> <height> <project> <level> [view], inside gpu.sh (timings: also timing.sh), from slots/3: time per pass and memory of main
B=/d/pulsar-builds; T=$B/kept/bench-main-ahead; [[ $1 == *-zeroday || $1 == *-trees ]] && export BASELINE_MOVES=90; O=$B/results/baseline-efcfe2ee5/bench/$1-$4-$2; mkdir -p $O; cd $B/slots/3/plugins/installed || exit 1
export WGPU_BACKEND=$2 UPSCALER_BENCH_WIDTH=$3 UPSCALER_BENCH_HEIGHT=$4 PULSAR_BENCH_PROJECT=$5 PULSAR_BENCH_LEVEL=$6 UPSCALER_BENCH_VIEW=$7 PULSAR_BENCH_OUT=$(cygpath -m $O) CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/3/plugins/installed PATH="$T:$(cygpath "$(rustc --print target-libdir)"):$PATH"
E=zz_baseline_bench.exe; s=$(date +%s); nvidia-smi --query-gpu=clocks.sm,utilization.gpu,power.draw --format=csv,noheader,nounits -lms 500 > $O/clock.csv 2>/dev/null & c=$!; timeout -k 5 900 $T/$E --ignored --nocapture > $O/log.txt 2>&1; r=$?; kill $c
echo "$1 $4p $2: exit $r, $(( $(date +%s)-s )) s; $(grep -E '^TOTAL|^MEMORY|^BRIGHT' $O/log.txt | cut -c1-130 | tr '\n' ';')"; grep -E '^PASS balanced still' $O/log.txt | head -6 | cut -c21- | tr '\n' ';'; echo
awk -F', ' '$2>40{n++;c+=$1;u+=$2;p+=$3} END{if(n)printf "card while busy: %d MHz, %d%%, %d W\n",c/n,u/n,p/n}' $O/clock.csv
