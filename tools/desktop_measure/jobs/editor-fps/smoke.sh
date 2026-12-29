#!/usr/bin/env bash
# smoke.sh, from slots/2: makes the window layout file, then one short run of each scene of B, to see that the timing script works. Not a timing.
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; cd /d/pulsar-builds/slots/2; mkdir -p $J/smoke
export JOB_DARK=1 JOB_RT=1 JOB_KEPT=B JOB_SMOKE=1
[ -e $J/layout-seed.json ] || JOB_TAG=seed JOB_SEED=1 JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh editor-fps bash $J/runref.sh seed > $J/smoke/seed.log 2>&1; echo "seed exit $?, $(stat -c %s $J/layout-seed.json)"
JOB_TAG=smoke-plain JOB_SCENE=plain JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $L/gpu.sh editor-fps bash $J/pacein.sh > $J/smoke/plain.log 2>&1; echo "plain exit $?"
JOB_TAG=smoke-planet JOB_SCENE=planet JOB_VULKAN=1 JOB_LEVEL=scene/default.level JOB_PROJECT=D:/pulsar-builds/projects/voxel_planet bash $L/gpu.sh editor-fps bash $J/pacein.sh > $J/smoke/planet.log 2>&1; echo "planet exit $?"
for f in seed plain planet; do echo "== $f"; grep -v '^#' $J/smoke/$f.log | tail -25 | cut -c1-300; done
