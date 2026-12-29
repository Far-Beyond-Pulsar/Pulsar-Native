#!/usr/bin/env bash
# gitests-main.sh, from slots/3 at main efcfe2ee5: the two GI tests that fail on 6803e49b2, on main, on both APIs
B=/d/pulsar-builds; O=$B/results/dots/gitests-main; mkdir -p $O; cd $B/slots/3 || exit 1; git log -1 --format=%h
bash $B/locks/build.sh dots bash -c 'just test-crate-release helio-pass-gi --test reflections --test mesh_gi_graph --no-run' > $O/build.log 2>&1 || { tail -n 20 $O/build.log; exit 1; }
bash $B/locks/gpu.sh dots bash -c 'for a in dx12 vulkan; do WGPU_BACKEND=$a just test-crate-release helio-pass-gi --test reflections --test mesh_gi_graph --no-fail-fast -- --nocapture --test-threads=1 > /d/pulsar-builds/results/dots/gitests-main/$a.log 2>&1; echo "$a: exit $?"; done' 2>&1 | grep -v '^\[lock'
for a in dx12 vulkan; do echo "== $a"; grep -aE 'FAILED|panicked|^off:|metal in the mirror|roughness 0.35|^test result|RequestDevice' $O/$a.log; done
