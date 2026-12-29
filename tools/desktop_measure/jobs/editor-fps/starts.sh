#!/usr/bin/env bash
# starts.sh, from slots/2: Vulkan starts in turns, A = main, B = PR 2627, plain Sponza and with curtains, 6 each on a warm pipeline cache; then 2 each with both cache files put aside (the driver's own shader cache stays)
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/2; P=/d/pulsar-builds/projects/voxel-reference-project/.pulsar/cache/pipeline_cache.bin; F=/d/pulsar-builds/target-2/pulsar/pipeline_cache.vulkan.bin
four() { for k in $2; do for s in plain curtains; do [ -e $J/starts/$k-$s-$1.done ] && continue; bash $J/startrun.sh $k $s $1; touch $J/starts/$k-$s-$1.done; done; done; }
cold() { for k in $2; do mkdir -p $J/starts/aside; mv $P $J/starts/aside/p.bin; mv $F $J/starts/aside/f.bin; bash $J/startrun.sh $k plain cold$1; mv -f $J/starts/aside/p.bin $P; mv -f $J/starts/aside/f.bin $F; done; }
export -f four cold; export J P F
for i in 1 2 3 4 5 6; do [ $((i%2)) = 1 ] && o="A B" || o="B A"; bash $L/gpu.sh editor-fps bash -c "four $i '$o'" 2>&1 | grep -v '^\[lock'; done
for i in 1 2; do [ $i = 1 ] && o="A B" || o="B A"; bash $L/gpu.sh editor-fps bash -c "cold $i '$o'" 2>&1 | grep -v '^\[lock'; done
for a in dx12 vulkan; do bash $L/gpu.sh editor-fps bash $J/safety.sh $a B > $J/safety/B-$a.out 2>&1; echo "safety $a: exit $?"; grep -E ' SAFETY |EDITOR GONE' $J/safety/B-$a.out | cut -c1-900; done
