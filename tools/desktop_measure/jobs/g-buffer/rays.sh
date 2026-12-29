#!/usr/bin/env bash
# rays.sh, slot 8, "g-buffer-ray-count" for "Prototype a smaller G-buffer" (incoming/g-buffer-rays/README.md): count the bounced light's shadow rays in the bar with three programs. a = main b3971558, b = 0d467dee, both with the counters; c = b with the old packing of directions. A count, no timing. The patches are taken out again; commits nothing.
B=/d/pulsar-builds; I=$B/incoming/g-buffer-rays; O=$B/results/g-buffer/rays; mkdir -p $O; cd $B/slots/8 || exit 1; export B I O
prog() { local K=$B/kept/g-buffer-rays-$1 LOG=$B/logs/build-g-buffer-rays-$1.log R=$(cygpath "$CARGO_TARGET_DIR")/release
  find crates plugins -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  cargo build --release --locked -p gi-examples --lib --bin interior_walk -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/interior_walk.exe $R/*_dylib.dll $R/{scenedb,profiling}_{api,impl}.dll $K/ || return 1; python -I $B/tools/agree.py "$(cygpath -m $K)" interior_walk.exe scenedb_impl.dll profiling_impl.dll | cut -c1-200; [ ${PIPESTATUS[0]} = 0 ] || return 1; git log -1 --format='%H %s' > $K/commit.txt; echo "$1 built $(date +%T): $(cat $K/commit.txt)"; }
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
clean() { git -C plugins/vendor/gi checkout -q -- .; git -C crates/renderer/helio checkout -q -- .; }
build() { [ -z "$(git status --short)" ] || { echo "slot 8 has changes"; git status --short; return 1; }; git fetch -q origin main claude/project-thread-xr5irx
  at 0d467dee && git -C plugins/vendor/gi apply $(cygpath -m $I/gi-counters.patch) && prog b && git -C crates/renderer/helio apply $(cygpath -m $I/helio-old-packing.patch) && prog c; clean
  at b3971558 && git -C plugins/vendor/gi apply $(cygpath -m $I/gi-counters.patch) && prog a; clean; echo "left in the checkout: $(git status --short | wc -l) changes"; }
go() { export PATH="$(cygpath "$(rustc --print target-libdir)"):$PATH" HELIO_SHADER_HOT_RELOAD=0 WGPU_BACKEND=dx12; local S=$B/slots/8 K=$B/kept/g-buffer-rays; timeout -k 5 1800 bash $I/run.sh $S $K-a $S $K-b $S $K-c $O D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf; }
export -f prog at clean build go; l() { grep -v '^\[lock'; }
bash $B/locks/build.sh g-buffer-ray-count bash -c build 2>&1 | l
[ -e $B/kept/g-buffer-rays-b/commit.txt ] && [ -e $B/kept/g-buffer-rays-c/commit.txt ] || { echo "ray count done, not built"; exit 1; }
bash $B/locks/gpu.sh g-buffer-ray-count bash -c go 2>&1 | l; echo "ray count done $(date +%T)"
