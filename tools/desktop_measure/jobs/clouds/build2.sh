#!/usr/bin/env bash
# build.sh, slot 5: cloud_trace_gpu of Pulsar-Native 3039 at 2de6caad3, release (test-crate-release: the steps say test-crate, a debug build; the GPU times are the shaders'), kept in kept/clouds2. Goes back to 3893d7e14. Commits nothing.
B=/d/pulsar-builds; K=$B/kept/clouds2; O=$B/results/clouds2; C=2de6caad32915be6b75c452f448d50ea036a2195; mkdir -p $O; cd $B/slots/5 || exit 1
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
one() { local e f n R=$(cygpath "$CARGO_TARGET_DIR")/release r; [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin claude/project-thread-jwuirb; at $C || return 1
  find plugins/vendor/{sky,neural_fluids} crates/renderer/helio -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  echo "at $(git log -1 --format='%h %s'), helio $(git -C crates/renderer/helio rev-parse --short HEAD), sky $(git -C plugins/vendor/sky rev-parse --short HEAD), neural_fluids $(git -C plugins/vendor/neural_fluids rev-parse --short HEAD)"
  just test-crate-release helio-pass-sky --test cloud_trace_gpu --no-run > $O/build.log 2>&1; r=$?
  if [ $r = 0 ]; then mkdir -p $K; for f in $R/*.dll; do n=$(basename $f); [ -e $R/deps/$n ] && [ $R/deps/$n -nt $f ] && f=$R/deps/$n; cp $f $K/; done; e=$(ls -t $R/deps/cloud_trace_gpu-*.exe | head -1); cp $e $K/cloud_trace_gpu.exe; echo "built $(date -r $e '+%F %T')"; echo $C > $K/commit.txt; else grep -E '^error' -A10 $O/build.log | head -40; fi
  at 3893d7e14; git status --short; echo "back at $(git log -1 --format=%h)"; return $r; }
export -f one at; export B K O C; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "clouds build: exit $r $(date +%T)"; exit $r
