#!/usr/bin/env bash
# buildabc.sh: through build.sh. The moving crowd at A = 9c6865d75, B = A with meshes f84764d9, C = 487e1eab6; then slot 7 back to 2719c5aad. Not while buildrays.sh runs
J=/d/pulsar-builds/jobs/vg-slower; S=/d/pulsar-builds/slots/7; M=plugins/vendor/meshes; cd $S; bad=0
go() { git diff --quiet -- Cargo.lock || cp Cargo.lock $J/lock-$(date +%s); git checkout -q -- Cargo.lock; git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update -q --init --recursive && [ -z "$(git submodule status --recursive | grep '^[+U-]')" ]; }
one() { cp Cargo.lock $J/lock-before; bash $J/buildtests.sh $1 crowd || bad=1; { echo; echo "$2"; git submodule status; } >> /d/pulsar-builds/kept/vg-tests-$1-crowd/commit.txt; cmp -s Cargo.lock $J/lock-before && echo "$1: Cargo.lock unchanged" || echo "$1: CARGO.LOCK CHANGED: $(git diff --stat Cargo.lock | tail -1)"; }
if go 9c6865d75; then one crowdA "A: main 9c6865d75"
  if git -C $M checkout -q --detach f84764d9 && git -C $M submodule update -q --init --recursive; then one crowdB "B: A with meshes f84764d9"; else echo "B: CHECKOUT FAILED"; bad=1; fi
else echo "A: CHECKOUT FAILED"; bad=1; fi
if go 487e1eab6; then one crowdC "C: 487e1eab6, own pins"; else echo "C: CHECKOUT FAILED"; bad=1; fi
go 2719c5aad && echo "slot 7 back at $(git rev-parse --short HEAD), done $(date +%T)" || { echo "SLOT 7 NOT BACK"; bad=1; }
for v in A B C; do cat /d/pulsar-builds/kept/vg-tests-crowd$v-crowd/list.txt; sha256sum /d/pulsar-builds/kept/vg-tests-crowd$v-crowd/{crowd_frames*.exe,scenedb_impl.dll,profiling_impl.dll} | cut -c1-12 | tr '\n' ' '; echo; done; bash $J/buildcopy.sh || bad=1; exit $bad
