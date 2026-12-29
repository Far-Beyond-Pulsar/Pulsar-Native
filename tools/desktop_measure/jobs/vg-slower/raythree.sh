#!/usr/bin/env bash
# raythree.sh: inside gpu.sh. The three ray tests that always fail, each alone three times; as the test picks its card, on Vulkan's NVIDIA driver only, and on DX12 (Vulkan drivers switched off for the process: the test reads no WGPU_BACKEND)
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; k=/d/pulsar-builds/kept/vg-tests-main-geometry; L=$J/logs/raythree; mkdir -p $L; IFS='|' read -r e d n < <(grep "|mesh_rays_gpu$" $k/list.txt); cd $d
export PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d; T="graph::a_mesh_that_does_not_deform_keeps_its_blas_until_marked_dynamic graph::the_projection_follows_edits_moves_transmission_and_removal graph::emitters::only_a_scene_with_an_emitter_holds_its_points"
declare -A E=([default]="VK_X=0" [wgpu_dx12]="WGPU_BACKEND=dx12" [dx12]="VK_LOADER_DRIVERS_DISABLE=*")
for m in default wgpu_dx12 dx12; do echo "== $m (${E[$m]})"
  for t in $T; do for i in 1 2 3; do o=$L/$m-${t##*::}-$i.log; env ${E[$m]} RUST_BACKTRACE=1 timeout 120 $k/$e --exact $t --nocapture > $o 2>&1 < /dev/null; echo "$i ${t##*::}: exit $?, $(grep -h -A3 'panicked at' $o | grep -v -E '^note|^stack' | sed 's/.*panicked at/at/' | paste -sd' ' | cut -c1-260) $(grep -h '^no ray' $o)"; done; done
  rm -f $L/stop; powershell.exe -NoProfile -ExecutionPolicy Bypass -File $(cygpath -w $J/gpuwatch.ps1) ${e%.exe} $(cygpath -w $L/$m-card.txt) $(cygpath -w $L)\\stop & w=$!; sleep 3
  env ${E[$m]} VK_LOADER_DEBUG=driver timeout 300 $k/$e > $L/$m-whole.log 2>&1 < /dev/null; touch $L/stop; wait $w; echo "whole program: $(grep '^test result' $L/$m-whole.log)"; grep -E '^test .*FAILED' $L/$m-whole.log; cat $L/$m-card.txt; done
grep -h -i -E "driver" $L/default-whole.log | sort -u | head -12
