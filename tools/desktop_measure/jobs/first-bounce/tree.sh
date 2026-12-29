#!/usr/bin/env bash
# tree.sh: the source files (WGSL, Rust, Cargo.toml) of Pulsar-Native de4fac4b with Plugin_GI 1995d2d, beside every checkout, for HELIO_SHADER_ROOT. GI and Helio are clones of their own, because the kit's parts.py puts them back with git checkout.
B=/d/pulsar-builds; S=$B/slots/2; T=$B/jobs/first-bounce/tree; M=de4fac4b408384f80060241aa9bf2a796e14296d; [ -e $T/ready ] && exit 0; mkdir -p $T; cd $S || exit 1
git archive $M -- ':(glob)**/*.wgsl' ':(glob)**/*.rs' ':(glob)**/Cargo.toml' | tar -x -C $T || exit 1
git ls-tree -r $M | grep '^160000' | while read _ _ c p; do case $p in plugins/vendor/gi|crates/renderer/helio) [ $p = plugins/vendor/gi ] && c=1995d2d9c79771c787d64a692e90781532da3c49; rmdir $T/$p 2>/dev/null; git clone -q --no-checkout $S/$p $T/$p && git -C $T/$p checkout -q --detach $c || { echo "failed: $p"; exit 1; } ;;
  *) git -C $p ls-tree -r --name-only $c 2>/dev/null | grep -qE '\.wgsl$' || continue; mkdir -p $T/$p; git -C $p archive $c -- ':(glob)**/*.wgsl' ':(glob)**/*.rs' ':(glob)**/Cargo.toml' | tar -x -C $T/$p || echo "failed: $p" ;; esac; done
git -C $T/plugins/vendor/gi log -1 --format=%h && git -C $T/crates/renderer/helio log -1 --format=%h && touch $T/ready; find $T -name '*.wgsl' | wc -l
