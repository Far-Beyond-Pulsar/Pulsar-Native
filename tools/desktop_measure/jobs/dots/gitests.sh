#!/usr/bin/env bash
# gitests.sh <build|run>, slot 2 at 6803e49b2: the GI plugin's own tests on the card. build inside the build place, run inside the GPU's (from rest4.sh)
B=/d/pulsar-builds; O=$B/results/dots/gitests-6803e49b2; mkdir -p $O; cd $B/slots/2 || exit 1
if [ $1 = build ]; then rm -f $O/built $O/nobuild; bash $B/locks/build.sh dots bash -c 'git log -1 --format=%h; git status --short; just test-crate-release helio-pass-gi --no-run' > $O/build.log 2>&1 && touch $O/built || touch $O/nobuild; tail -n 25 $O/build.log; exit; fi
[ -e $O/done ] && exit; for a in dx12 vulkan; do WGPU_BACKEND=$a RUST_BACKTRACE=1 timeout -k 5 900 just test-crate-release helio-pass-gi --no-fail-fast -- --nocapture --test-threads=1 > $O/$a.log 2>&1; echo "gi tests $a: exit $? $(date +%T)"; grep -aE '^test result|FAILED|panicked' $O/$a.log; done; touch $O/done
