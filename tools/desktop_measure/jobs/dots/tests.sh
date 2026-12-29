#!/usr/bin/env bash
# tests.sh, from slots/2: once both sides are built, the ray tier test of the branch, kept with its own libraries
B=/d/pulsar-builds; L=$B/locks; J=$B/jobs/dots; cd $B/slots/2; until [ -e $J/built ]; do [ -e $J/failed ] && exit 1; sleep 5; done
bash $L/build.sh dots bash -c 'just test-crate-release installed_plugins --test ray_tier_acceptance --no-run || exit 1; R=$(cygpath "$CARGO_TARGET_DIR")/release; K=/d/pulsar-builds/kept/dots-branch-tests; mkdir -p $K; cp $R/*.dll $K/; cp $R/deps/$(ls -t $R/deps | grep -E "^ray_tier_acceptance-[0-9a-f]+\.exe$" | head -1) $K/ray_tier_acceptance.exe; git rev-parse HEAD > $K/commit.txt' > $B/logs/build-dots-tests.log 2>&1 && touch $J/ready || touch $J/failed; ls $J; git log -1 --format=%h
