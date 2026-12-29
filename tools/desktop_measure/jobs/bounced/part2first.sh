#!/usr/bin/env bash
# part2first.sh, slot 5: the frame times of part23.sh on their own, straight after the voxel planet; then run2.sh's four averages (which guard on bright rays takes light from the wall) when the card is free
. /d/pulsar-builds/jobs/bounced/env.sh; cd $B/slots/5 || exit 1
eval "$(sed -n '/^env0() {/p; /^use() {/p; /^times() {/,/^    (/p' $J/part23.sh)"; type times | grep -q timesreport || exit 1
go2() { local K=$B/kept/bounced-after; export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" RUST_LOG=info WGPU_BACKEND=dx12 PYTHON=$J/python-i.sh HELIO_SHADER_ROOT=D:/pulsar-builds/jobs/bounced/tree-after; cd $K && bash $J/kit2/run2.sh $K/interior_walk.exe $J/tree-after $O/averages $BI after; }
export -f env0 use times go2; LOCK_SINCE='2026-12-29 04:03:50' bash $B/locks/timing.sh dots bash $B/locks/gpu.sh dots bash -c times 2>&1 | grep -v '^\[lock'; echo "bounced frame times done $(date +%T)"
LOCK_SINCE='2026-12-29 04:03:50' bash $B/locks/gpu.sh dots bash -c go2 2>&1 | grep -v '^\[lock'; for p in $G $H plugins/vendor/meshes; do git -C $J/tree-after/$p status --short; done; echo "bounced guards done $(date +%T)"
