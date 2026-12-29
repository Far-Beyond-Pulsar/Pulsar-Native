#!/usr/bin/env bash
# waits for each build it needs, then cooks its set through the build queue
J=/d/pulsar-builds/jobs/vg-slower; cd /d/pulsar-builds/slots/7; bad=0
for p in 22:char0 23:full 23g16:full16; do s=${p%%:*}; b=${p#*:}
  until [ -s /d/pulsar-builds/kept/vg-$b/commit.txt ]; do
    grep -qE "^(all done|$b: (BUILD|CHECKOUT|EDIT))" $J/logs/buildall.txt 2>/dev/null && [ ! -s /d/pulsar-builds/kept/vg-$b/commit.txt ] && { echo "cook $s: no build $b"; bad=1; continue 2; }; sleep 15; done
  bash /d/pulsar-builds/locks/build.sh vg-slower bash $J/cook.sh $s $b || bad=1
done; exit $bad
