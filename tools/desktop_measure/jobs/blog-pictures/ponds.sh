#!/usr/bin/env bash
# inside gpu.sh: both editors one after the other, from my copy of the version's files, with the shaders built into each program.
J=/d/pulsar-builds/jobs/blog-pictures
grep -q BOTH-BUILT $J/logs/ponds-build.log || { echo "not built yet, leaving the line"; exit 3; }
export HELIO_SHADER_HOT_RELOAD=0 BLOG_CWD=D:/pulsar-builds/jobs/blog-pictures/run-59e
for n in before at; do
  cp $J/run-59e/surface-$n.wgsl $J/run-59e/plugins/vendor/water/feature/shaders/surface.wgsl
  export BLOG_REL=D:/pulsar-builds/kept/blog-ponds-$n
  python $J/ed.py hold D:/pulsar-builds/jobs/blog-pictures/ponds 5 ponds-$n & python $J/ponds.py $n; wait
done
