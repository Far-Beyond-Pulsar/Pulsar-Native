#!/usr/bin/env bash
# hang.sh, inside gpu.sh, from slots/2: does the task "Build render pipeline" hang on main 585d818f too, without 3055? main585 three times on each API, in turns, by the same phase (quit). Then 3055 on Vulkan until it has closed twice while the level drew, at most 6 times.
B=/d/pulsar-builds; J=$B/jobs/editor-fps; L=$B/home-2/AppData/Roaming/Pulsar/Pulsar_Engine/data/logs; mkdir -p $B/results/hang
r() { local k=$1 a=$2 n=$3 v= t=$1-$2-$3 d f; [ $a = dx12 ] || v=1
  JOB_VULKAN=$v JOB_RT=1 JOB_KEPT=$k JOB_TAG=$t JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $J/runref.sh quit > $J/quit/$t.log 2>&1
  d=$(grep -oE 'log folder .*' $J/quit/$t.log | sed 's/.*[\\/]//' | tr -d '\r'); f=$L/$d/engine.log; cp $f $B/results/hang/$t-engine.log
  drew=$(grep -c "'gpu_ms': [1-9]" $J/quit/$t.log); echo "$t: level drew: $drew; pipelines built $(grep -c 'node(s) built in' $f), taken over $(grep -c 'render pipeline .* built in' $f), longest pipeline compile $(grep -oE 'in [0-9]+ ms\)' $f | grep -oE '[0-9]+' | sort -n | tail -1) ms, reported stalled $(grep -c 'Build render pipeline.*stalled: ' $f); encoder finish tasks before the build: $(awk '/queued: Build render pipeline/{print n+0; exit} /queued: Helio encoder finish/{n++}' $f); $(grep -hoE 'DREW.*start|QUIT.*gone after [0-9.]+ s|editor closed, exit.*' $J/quit/$t.log | tr '\n' ' ')"; }
# The first start on Vulkan waits up to 5 minutes for the level. If it doesn't come, the others wait 2 minutes, long enough for the stacks.
export JOB_WAIT=300; w() { [ $drew != 0 ] || export JOB_WAIT=120; }
r main585 vulkan 1; w; r main585 dx12 1; r quit vulkan 4; w
for n in 2 3; do r main585 vulkan $n; r main585 dx12 $n; done; r quit vulkan 5; echo "hang done $(date +%T)"
