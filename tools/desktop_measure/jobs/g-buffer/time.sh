#!/usr/bin/env bash
# time.sh, slot 3: the thread's own run.sh (incoming/gbuffer-prototype) with both programs, on DirectX 12 (the API a player gets here); shaders as built in, not from the checkout
B=/d/pulsar-builds; O=$B/results/g-buffer; mkdir -p $O/out; cd $B/slots/3 || exit 1; export B O
[ -e $B/kept/g-buffer-a/commit.txt ] && [ -e $B/kept/g-buffer-b/commit.txt ] || { echo "no programs"; echo "g-buffer done"; exit 1; }
go() { export PATH="$(cygpath "$(rustc --print target-libdir)"):$PATH" HELIO_SHADER_HOT_RELOAD=0 WGPU_BACKEND=dx12; cp $B/kept/g-buffer-a/commit.txt $O/out/a-commit.txt; cp $B/kept/g-buffer-b/commit.txt $O/out/b-commit.txt
  nvidia-smi --query-gpu=timestamp,clocks.sm,utilization.gpu,power.draw --format=csv,noheader,nounits -lms 500 > $O/out/clock.csv & local c=$!; timeout -k 5 3600 bash $B/incoming/gbuffer-prototype/run.sh $B/slots/3 $B/kept/g-buffer-a $B/slots/3 $B/kept/g-buffer-b $O/out D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf; kill $c; }
export -f go; LOCK_SINCE='2026-12-29 08:18:22' bash $B/locks/timing.sh smaller-g-buffer bash $B/locks/gpu.sh smaller-g-buffer bash -c go 2>&1 | tee $O/log.txt | grep -v '^\[lock'; echo "g-buffer done $(date +%T)"
