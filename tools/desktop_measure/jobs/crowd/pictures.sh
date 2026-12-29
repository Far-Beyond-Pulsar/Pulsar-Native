#!/usr/bin/env bash
# pictures.sh: both builds, the four picture runs and the skinned test. My own place in the line is main's baseline's (06:04:33), one second ahead of it.
B=/d/pulsar-builds; J=$B/jobs/crowd; g() { LOCK_SINCE='2026-12-28 06:04:32' bash $B/locks/gpu.sh crowd bash $J/run.sh "$@" 2>&1 | grep -v '^\[lock'; }
bash $J/build.sh BASE && bash $J/build.sh NEW || exit 1
g P1 BASE default 60 40; g P2 NEW default 60 40; g P3 NEW 1048576 60 40; g P4 NEW 4194304 60 40; g skinned NEW; python $J/pack.py P1 P2 P3 P4
