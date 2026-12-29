#!/usr/bin/env bash
# regress.sh <main|branch>, inside gpu.sh: voxel_craft_pose0_direct and the GI cases with the kept build, against the references of that side's checkout
B=/d/pulsar-builds; [ $1 = main ] && n=3 || n=2; K=$B/kept/dots-$1; O=$B/results/dots/regress/$1${2:+-$2}; mkdir -p $O; cd $B/slots/$n
PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" timeout -k 5 1500 $K/render_regress.exe run gi_cathedral gi_outdoor voxel_craft_pose0_direct --exe-dir $(cygpath -m $K) --keep-frames --out $(cygpath -m $O/out) > $O/log.txt 2>&1; echo "regress $1: exit $?"; grep -E '^\| [a-z_]+ \| (FAIL|pass)' $O/out/report.md
