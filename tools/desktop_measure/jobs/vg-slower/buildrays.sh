#!/usr/bin/env bash
# buildrays.sh: through build.sh. The far plants' ray test of Pulsar dd2ea324 (its own pins), then slot 7 back to 2719c5aad
J=/d/pulsar-builds/jobs/vg-slower; o=/d/pulsar-builds/kept/vg-tests-raycards; S=/d/pulsar-builds/slots/7; R=/d/pulsar-builds/target-7/release; PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe; cd $S; bad=0
STD=$(ls $(cygpath "$RUSTUP_HOME")/toolchains/1.99.1-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/lib/std-*.dll); [ -e $o ] && { echo "$o exists"; exit 1; }
go() { git diff --quiet -- Cargo.lock || cp Cargo.lock $J/lock-$(date +%s); git checkout -q -- Cargo.lock; git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update -q --init --recursive && [ -z "$(git submodule status --recursive | grep '^[+U-]')" ]; }
if go dd2ea324; then
  I='-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu'; log=$J/logs/buildtests-raycards; cp Cargo.lock $J/lock-before
  if cargo build --release -p meshes_plugin $I --lib > $log.log 2>&1 && cargo test --release -p meshes_plugin $I --test ray_plants_gpu --no-run --message-format=json-render-diagnostics > $log.json 2>> $log.log; then
    e=$($PY -I -c "import json,sys;print([json.loads(l)['executable'] for l in open(sys.argv[1],encoding='utf-8') if l.startswith('{') and '\"executable\":\"' in l and 'ray_plants_gpu' in l][-1].replace('\\\\','/'))" $log.json)
    mkdir -p $o && cp $R/*.dll $STD "$e" $o/ && echo "$(basename "$e")|$S/plugins/vendor/meshes|ray_plants_gpu" > $o/list.txt; { git rev-parse HEAD; git submodule status; } > $o/commit.txt; cat $o/list.txt; echo "raycards ready $(date +%T)"
  else echo "BUILD FAILED"; grep -m6 -A8 -E '^error' $log.log; bad=1; fi
  cmp -s Cargo.lock $J/lock-before && echo "Cargo.lock unchanged" || echo "CARGO.LOCK CHANGED"
else echo "CHECKOUT FAILED"; git submodule status --recursive | grep '^[+U-]' | head; bad=1; fi
go 2719c5aad && echo "slot 7 back at $(git rev-parse --short HEAD), done $(date +%T)" || { echo "SLOT 7 NOT BACK"; bad=1; }; bash $J/buildparts.sh || bad=1; exit $bad
