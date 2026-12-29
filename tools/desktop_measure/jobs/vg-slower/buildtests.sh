#!/usr/bin/env bash
# buildtests.sh <label> geometry|crowd...: run through build.sh in slot 7. Keeps test programs + libraries in kept/vg-tests-<label>-<group>
J=/d/pulsar-builds/jobs/vg-slower; R=/d/pulsar-builds/target-7/release; l=$1; shift; bad=0; cd /d/pulsar-builds/slots/7
PY=$OWN_USER_HOME/AppData/Local/Programs/Python/Python312/python.exe
STD=$(ls $(cygpath "$RUSTUP_HOME")/toolchains/1.99.1-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/lib/std-*.dll)
IM='-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu'
for g in "$@"; do
  case $g in geometry) P='-p helio-pass-vg -p helio-pass-vg-cull -p helio-pass-vg-raster -p helio-pass-shadow -p helio-pass-mesh-rays'; T=${TESTS-} ;; crowd) P='-p installed_plugins'; T='--test crowd_frames' ;; esac
  o=/d/pulsar-builds/kept/vg-tests-$l-$g; log=$J/logs/buildtests-$l-$g; [ -e $o ] && { echo "$g: $o exists, skipped"; continue; }
  cargo build --release $P $IM --lib > $log.log 2>&1 && cargo test --release $P $IM $T --no-run --message-format=json-render-diagnostics > $log.json 2>> $log.log || { echo "$g: BUILD FAILED $(date +%T)"; grep -m6 -A5 -E '^error' $log.log; bad=1; continue; }
  mkdir -p $o; cp $R/*.dll $STD $o/
  $PY -I - $log.json $o <<'P' || bad=1
import json,shutil,sys,os
n=0
with open(sys.argv[2]+"/list.txt","w",newline="\n") as out:
    for line in open(sys.argv[1],encoding="utf-8"):
        if not line.startswith("{"): continue
        m=json.loads(line)
        if m.get("reason")=="compiler-artifact" and m.get("executable") and m["profile"]["test"]:
            e=m["executable"]; shutil.copy2(e,sys.argv[2]); n+=1
            out.write(f"{os.path.basename(e)}|{os.path.dirname(m['manifest_path'])}|{m['target']['name']}\n".replace("\\","/"))
print(n,"test programs"); sys.exit(n==0)
P
  { git rev-parse HEAD; git submodule status plugins/vendor/meshes plugins/vendor/lights; } > $o/commit.txt
  if [ $g = geometry ] && [ -z "${TESTS-}" ]; then cargo test --release $P $IM --doc > $log-doc.log 2>&1; echo "doc tests exit $?: $(grep -c '^test result: ok' $log-doc.log) ok, $(grep -c 'FAILED' $log-doc.log) FAILED lines"; fi
  echo "$g: ready $(date +%T), $(grep Finished $log.log | tail -1)"
done; exit $bad
