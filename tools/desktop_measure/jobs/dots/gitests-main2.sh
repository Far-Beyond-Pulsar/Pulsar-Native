#!/usr/bin/env bash
# gitests-main2.sh, from slots/3 at main efcfe2ee5: the reflections tests on main, on both APIs, once the GI crates of slot 3 were touched (target-3 held the branch's)
B=/d/pulsar-builds; O=$B/results/dots/gitests-main2; mkdir -p $O; cd $B/slots/3 || exit 1; git log -1 --format=%h
bash $B/locks/build.sh dots bash -c 'just test-crate-release helio-pass-gi --test reflections --no-run' > $O/build.log 2>&1 || { tail -n 20 $O/build.log; exit 1; }
bash $B/locks/gpu.sh dots bash -c 'export HELIO_SHADER_HOT_RELOAD=0; for a in dx12 vulkan; do WGPU_BACKEND=$a just test-crate-release helio-pass-gi --test reflections --no-fail-fast -- --nocapture --test-threads=1 > /d/pulsar-builds/results/dots/gitests-main2/$a.log 2>&1; echo "$a: exit $?"; done' 2>&1 | grep -v '^\[lock'
for a in dx12 vulkan; do echo "== $a"; grep -aE 'FAILED|panicked|^off:|metal in the mirror|roughness 0.35|^test result|RequestDevice' $O/$a.log; done
