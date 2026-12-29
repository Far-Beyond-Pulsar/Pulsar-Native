#!/usr/bin/env bash
# job.sh: the first-bounce kit of "Match Blender at 165 fps" (which part of the bounced light is too bright in the bar), with the program of Plugin_GI 1995d2d on Pulsar-Native de4fac4b. The kit's run.sh is kit.sh here; its shader edits go into tree/ (HELIO_SHADER_ROOT), not into a checkout. Commits nothing.
B=/d/pulsar-builds; J=$B/jobs/first-bounce; O=$B/results/first-bounce-3; bash $J/tree.sh || exit 1; export B J O
go() { K=$B/kept/give-back-after-1995d2d; export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" RUST_LOG=info WGPU_BACKEND=dx12 PYTHON=$J/python-i.sh HELIO_SHADER_ROOT=D:/pulsar-builds/jobs/first-bounce/tree; cd $K && bash $J/kit4/run.sh $K/interior_walk.exe $J/tree $O D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf; }
cd $B/slots/2; export -f go; LOCK_SINCE='2026-12-29 04:03:48' bash $B/locks/gpu.sh dots bash -c go 2>&1 | grep -v '^\[lock'; git -C $J/tree/plugins/vendor/gi status --short; echo "first bounce 4 done $(date +%T)"
