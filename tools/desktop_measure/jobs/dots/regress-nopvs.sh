#!/usr/bin/env bash
# regress-nopvs.sh <main|branch>, inside gpu.sh: the cathedral cases with the build without baked visibility, against the references of that side's checkout
B=/d/pulsar-builds; [ $1 = main ] && n=3 || n=2; K=$B/kept/dots-$1; O=$B/results/dots/regress-nopvs/$1; mkdir -p $O; cd $B/slots/$n
PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" timeout -k 5 1500 $K/render_regress.exe run gi_cathedral --exe-dir $(cygpath -m $K) --keep-frames --out $(cygpath -m $O/out) > $O/log.txt 2>&1; echo "regress $1: exit $?"; grep -E '^\| [a-z_]+ \| (FAIL|pass)' $O/out/report.md
