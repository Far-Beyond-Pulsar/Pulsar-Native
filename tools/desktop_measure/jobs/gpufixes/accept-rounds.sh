#!/usr/bin/env bash
# accept-rounds.sh <round>: inside gpu.sh; the three toggling tests and the impostor views on DirectX 12 with the fix, and whether a build ran beside them
R=/d/pulsar-builds/results/gpufixes; export ROUND=$1; b=$(date '+%F %T'); ( while kill -0 $$ 2>/dev/null; do tasklist 2>/dev/null | grep -ciE '^(rustc|link|cl|lld-link)\.exe'; sleep 10; done > $R/accept/round-$1-compilers.txt ) &
bash $R/accept-run.sh fix dx12 virtual_geometry_acceptance toggling_virtual_geometry_among_many_meshes_leaves_the_others_in_place toggling_virtual_geometry_beside_a_classic_viewport_leaves_the_others_in_place toggling_virtual_geometry_with_two_viewports_leaves_the_others_in_place
bash $R/accept-run.sh fix dx12 impostor_acceptance every_impostor_debug_view_paints_the_mesh
echo "round $1, $b to $(date +%T): compilers running, one count each 10 s: $(tr '\n' ' ' < $R/accept/round-$1-compilers.txt)"
