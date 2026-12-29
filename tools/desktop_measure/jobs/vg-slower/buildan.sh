#!/usr/bin/env bash
# buildan.sh: through build.sh. crowd_frames at A = main d55480baf and N = ba003fb4d (claude/shadow-dirty-side-by-side); then slot 7 back to 2719c5aad
J=/d/pulsar-builds/jobs/vg-slower; cd /d/pulsar-builds/slots/7; bad=0; export GIT_TERMINAL_PROMPT=0
go() { git diff --quiet -- Cargo.lock || cp Cargo.lock $J/lock-$(date +%s); git checkout -q -- Cargo.lock; git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update -q --init --recursive && [ -z "$(git submodule status --recursive | grep '^[+U-]')" ]; }
one() { go $2 || { echo "$1: CHECKOUT FAILED"; bad=1; return; }; cp Cargo.lock $J/lock-before; bash $J/buildtests.sh $1 crowd || bad=1; k=/d/pulsar-builds/kept/vg-tests-$1-crowd; { echo; echo "$1 $2"; git submodule status; } >> $k/commit.txt; cmp -s Cargo.lock $J/lock-before && echo "$1: Cargo.lock unchanged" || echo "$1: CARGO.LOCK CHANGED: $(git diff --stat Cargo.lock | tail -1)"; cat $k/list.txt; sha256sum $k/{crowd_frames*.exe,meshes_plugin.dll,scenedb_impl.dll,profiling_impl.dll} | cut -c1-12 | tr '\n' ' '; echo; }
one crowdMain2 d55480baf; one crowdN ba003fb4d
go 2719c5aad && echo "slot 7 back at $(git rev-parse --short HEAD), done $(date +%T)" || { echo "SLOT 7 NOT BACK"; bad=1; }; exit $bad
