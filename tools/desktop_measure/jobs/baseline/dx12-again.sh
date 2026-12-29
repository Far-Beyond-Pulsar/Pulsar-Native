#!/usr/bin/env bash
# dx12-again.sh, inside gpu.sh, from slots/3: the DirectX 12 tests that failed or did not run, again with 20 times the frames to settle (are the pipelines only late?), then with the usual frames
B=/d/pulsar-builds; T=$B/kept/tests-main; O=$B/results/baseline-efcfe2ee5/tests-dx12-again; F=$B/results/baseline-efcfe2ee5/tests-dx12/render_acceptance.log; mkdir -p $O; cd $B/slots/3/plugins/installed || exit 1
export WGPU_BACKEND=dx12 PATH="$T:$(cygpath "$(rustc --print target-libdir)"):$PATH" CARGO_MANIFEST_DIR=D:/pulsar-builds/slots/3/plugins/installed RUST_LOG=error
failed=$(grep -aoE "^thread '[a-z_0-9:]+'.*panicked" $F | cut -d"'" -f2)
norun=$($T/render_acceptance.exe --list 2>/dev/null | sed -n 's/: test$//p' | grep -vxF -f <(grep -aoE '^test [a-z_0-9:]+' $F | cut -c6- | sort -u | grep -v the_bundled_lens)); echo "failed: $(echo "$failed" | wc -l), did not run: $(echo $norun)"
D=${SETTLE:-160}; go() { n=$1; f=$2; shift 2; RENDER_ACCEPTANCE_SETTLE_FRAMES=$f timeout -k 5 1500 $T/$X.exe --exact "$@" --nocapture --test-threads=1 > $O/$n.log 2>&1; echo "$n ($f frames): exit $? $(grep -a '^test result' $O/$n.log | cut -c1-70)"; grep -aE 'panicked' -A1 $O/$n.log | cut -c1-260; }
X=render_acceptance; go settle-a $D $(echo "$failed" | awk 'NR%2') & X=render_acceptance; go settle-b $D $(echo "$failed" | awk 'NR%2==0') & go norun $D $norun & wait
X=render_acceptance; go usual 8 $failed
X=virtual_geometry_acceptance; go vg 8 toggling_virtual_geometry_among_many_meshes_leaves_the_others_in_place toggling_virtual_geometry_with_two_viewports_leaves_the_others_in_place
X=impostor_acceptance; go impostor 8 every_impostor_debug_view_paints_the_mesh
