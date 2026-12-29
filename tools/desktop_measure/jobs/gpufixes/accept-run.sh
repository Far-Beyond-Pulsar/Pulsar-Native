#!/usr/bin/env bash
# accept-run.sh <fix|main> <dx12|vulkan> <program> [test...]: inside gpu.sh; one acceptance program, all tests or the named ones
B=/d/pulsar-builds; case $1 in fix) K=$B/kept/gpufixes-accept; S=4;; fix2) K=$B/kept/gpufixes-accept2; S=4;; main) K=$B/kept/tests-main; S=3;; esac; v=$1; a=$2; n=$3; shift 3
cd $B/slots/$S/plugins/installed || exit 1; O=$B/results/gpufixes/accept/$v-$a-$n${1:+-some}${ROUND:+-r$ROUND}.log; export WGPU_BACKEND=$a CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/$S/plugins/installed RUST_LOG=${ACCEPT_LOG:-error} PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"; unset RENDER_ACCEPTANCE_SETTLE_FRAMES
[ $n = impostor_acceptance ] && { export RENDER_ACCEPTANCE_DUMP_DIR=D:/pulsar-builds/results/gpufixes/accept/dump-$v-$a-r${ROUND:-0}; mkdir -p "$RENDER_ACCEPTANCE_DUMP_DIR"; }
s=$(date +%s); timeout -k 5 3400 $K/$n.exe ${1:+--exact "$@"} --nocapture --test-threads=1 > $O 2>&1; r=$?; echo "$v $a $n: exit $r, $(( $(date +%s)-s )) s | $(grep -a '^test result' $O | cut -c1-110)"; grep -aE "^thread '.*panicked" -A1 $O | cut -c1-300
