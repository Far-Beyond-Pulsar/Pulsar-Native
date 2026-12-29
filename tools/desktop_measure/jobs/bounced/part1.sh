#!/usr/bin/env bash
# part1.sh: the kit's five averages of the bar's bounced light. The kit's shader edits go into tree-after, not into a checkout.
. /d/pulsar-builds/jobs/bounced/env.sh; cd $B/slots/5 || exit 1; mkdir -p $O/averages
go() { local s=$1 K=$B/kept/bounced-$1; ( export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" RUST_LOG=info WGPU_BACKEND=dx12 PYTHON=$J/python-i.sh HELIO_SHADER_ROOT=D:/pulsar-builds/jobs/bounced/tree-$s; cd $K && bash $J/kit/run.sh $K/interior_walk.exe $J/tree-$s $O/averages $BI $s ); }
export -f go; LOCK_SINCE='2026-12-29 04:03:48' bash $B/locks/gpu.sh dots bash -c 'go after; go before' 2>&1 | grep -v '^\[lock'; for p in $G $H plugins/vendor/meshes; do git -C $J/tree-after/$p status --short; done; echo "bounced averages done $(date +%T)"
