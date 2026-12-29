#!/usr/bin/env bash
# copyrun.sh plain|a|b|c <n>: inside gpu.sh, one run per lock. The ray tests at the copy build
export HELIO_SHADER_HOT_RELOAD=0; J=/d/pulsar-builds/jobs/vg-slower; k=/d/pulsar-builds/kept/vg-tests-copy-geometry; L=$J/logs/copy; mkdir -p $L; IFS='|' read -r e d n < <(grep "|mesh_rays_gpu$" $k/list.txt) || exit 1; cd $d; t=a_ray_does_not_meet_the_copy_of_the_surface_it_leaves
unset VGX_ROUNDS; case $1 in plain) x="" ;; a) export VGX_ROUNDS=60; x="--nocapture" ;; b) export VGX_ROUNDS=200; x="--exact $t --nocapture" ;; c) export VGX_ROUNDS=60; x="--nocapture --test-threads=1" ;; esac
o=$L/$1-$2.log; PATH="$k:$PATH" CARGO_MANIFEST_DIR=$d timeout 1200 $k/$e $x > $o 2>&1 < /dev/null; r=$?
echo "== $1 $2: exit $r; $(grep -h '^test result' $o)"; grep -h -E 'DIAG' $o | grep 'wrong of'; grep -E '^test .*FAILED|^ +[a-z_:]+$' $o | sort -u; grep -A2 'panicked at' $o | cut -c1-300; grep DIAG $o | grep -v 'wrong of' | head -60; exit 0
