#!/usr/bin/env bash
# rare.sh, slot 5: run3.sh's two averages (light cut from a bright ray goes back to its own texel where the texel finds such light often), at the next gap on the card; puts the shaders of tree-after back
. /d/pulsar-builds/jobs/bounced/env.sh; cd $B/slots/5 || exit 1
go3() { local K=$B/kept/bounced-after; export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" RUST_LOG=info WGPU_BACKEND=dx12 PYTHON=$J/python-i.sh HELIO_SHADER_ROOT=D:/pulsar-builds/jobs/bounced/tree-after; cd $K && bash $J/kit3/run3.sh $K/interior_walk.exe $J/tree-after $O/averages $BI after; }
export -f go3; bash $B/locks/gpu.sh dots bash -c go3 2>&1 | grep -v '^\[lock'; for p in $G $H plugins/vendor/meshes; do git -C $J/tree-after/$p status --short; done
A=$O/averages; for n in one-rare rare; do echo "$n: $(ls $A/$n | wc -l) files, errors $(grep -ciE 'validation error|panicked|device lost' $A/$n.log), shaders from disk $(grep -c 'from disk' $A/$n.log)"; done; f=$(ls -v $A/rare/*.png | tail -1); mkdir -p $O/send && cp $A/one-rare.npz $O/send/bounced-one-rare.npz && cp $A/rare.npz $O/send/bounced-rare.npz && cp $f $O/send/bounced-rare.png; echo "rare done $(date +%T)"
