#!/usr/bin/env bash
# tests22.sh: inside gpu.sh. shad22: the shadow test three times (its Apart lines), the cull tests, the ray tests with the rare one ten times
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; k=/d/pulsar-builds/kept/vg-tests-shad22-geometry; L=$J/logs/tests-shad22; mkdir -p $L; export PATH="$k:$PATH"
one() { IFS='|' read -r e d n < <(grep "|$1\$" $k/list.txt); shift; o=$1; shift; (cd $d && CARGO_MANIFEST_DIR=$d timeout 900 $k/$e "$@") > $L/$o.log 2>&1 < /dev/null; echo "$o: exit $?, $(grep '^test result' $L/$o.log | tail -1)"; grep -E '^test .*FAILED' $L/$o.log; }
bash $J/compilelog.sh shad22
for r in 1 2 3; do SHADOW_FACES=1 one shadow_casters shadow-$r --exact clusters_cast_the_shadow_of_the_mesh_they_are_cut_from --nocapture; grep Apart $L/shadow-$r.log; done
one gpu_cull gpu_cull; bash $J/rays-run.sh 10 shad22
