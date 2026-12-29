#!/usr/bin/env bash
# inside build.sh, from slots/8: the package project's game as the editor's "Build" does it, in a target folder of its own
export CARGO_TARGET_DIR='D:\pulsar-builds\target-8\game'
cd /d/pulsar-builds/projects/packages-grids-talk && cargo build --release; r=$?; echo "game build exit $r"; exit $r
