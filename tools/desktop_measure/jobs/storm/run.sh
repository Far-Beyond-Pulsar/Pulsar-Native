#!/usr/bin/env bash
# run.sh, slot 4, "thunderstorm-tests" for "Redesign the unified fluid system" (storm-tests/job.md, part 1): Pulsar-Native b5011ff3 (PR 3123): installed_plugins' lightning with pictures, what a storm costs (twice on a quiet card), and the sky's storm, lightning and weather tests, on DirectX 12 and Vulkan. Changes no assert, commits nothing.
export B=/d/pulsar-builds S=4; export O=$B/results/storm C=b5011ff338038a4b662f248b5c104b81fa15e9fd T="storm_gpu lightning_gpu cloud_weather_gpu"; mkdir -p $O; cd $B/slots/4 || exit 1; . $B/tools/testkit.sh
build() { git submodule update --init --recursive -q; [ -z "$(git status --short)" ] && [ "$(git rev-parse HEAD)" = $C ] || { echo "slot 4 is not clean at $C"; git status --short; return 1; }; echo "at $(git log -1 --format='%h %s'), sky $(git -C plugins/vendor/sky log -1 --format=%h)" | tee $O/commits.txt
  touch crates/external/pulsar-profiling/crates/profiling_impl/src/lib.rs # target-4 held this library from another workspace's build under the same name
  python -I $B/tools/testapi.py on plugins/installed plugins/vendor/sky; git diff --stat | tail -3; kit_make storm-lightning installed_plugins lightning; kit_make storm-sky helio-pass-sky $T; python -I $B/tools/testapi.py off plugins/installed plugins/vendor/sky; git status --short; }
dump() { mkdir -p $O/$1; export SCREEN_DUMP_DIR=$(cygpath -m $O/$1) SKY_DUMP=$(cygpath -m $O/$1); }
tests() { local a t; for a in dx12 vulkan; do kit_api $a; dump $a; kit_run storm-lightning lightning $B/slots/4/plugins/installed $O/$a-lightning.txt; for t in $T; do kit_run storm-sky $t $B/slots/4/plugins/vendor/sky/feature $O/$a-$t.txt; done; ls $O/$a; done; }
costs() { local a i; for i in 1 2; do for a in dx12 vulkan; do kit_api $a; dump $a-costs; kit_run storm-lightning lightning $B/slots/4/plugins/installed $O/$a-costs-$i.txt --ignored; done; done; }
export -f build dump tests costs; l() { grep -v '^\[lock'; }
LOCK_SINCE='2026-12-29 12:54:26' bash $B/locks/build.sh thunderstorm-tests bash -c build 2>&1 | l; bash $B/locks/gpu.sh thunderstorm-tests bash -c tests 2>&1 | l
bash $B/locks/timing.sh thunderstorm-tests bash $B/locks/gpu.sh thunderstorm-tests bash -c costs 2>&1 | l; echo "storm done $(date +%T)"
