#!/usr/bin/env bash
# buildall.sh [names...]: builds vg_stress for each variant in slot 7 and keeps it in kept/vg-<name>
L=/d/pulsar-builds/locks; S=/d/pulsar-builds/slots/7; J=/d/pulsar-builds/jobs/vg-slower; M=$S/plugins/vendor/meshes; G=$S/plugins/vendor/lights
P=vg/build/src/partition.rs; mkdir -p $J/logs
declare -A mesh=( [main]=53650e797 [char0]=1db65b1 [char]=1bd8756 [full]=b8d3f6a [full16]=b8d3f6a [shad]=21848c1d3 )
declare -A light=( [main]=884226a4f [char0]=4fcadf3 [char]=4fcadf3 [full]=4fcadf3 [full16]=4fcadf3 [shad]=4fcadf3 )
bad=0
for v in "${@:-char0 char full full16 shad main}"; do for n in $v; do
  out=/d/pulsar-builds/kept/vg-$n; [ -e $out ] && { echo "$n: $out exists, skipped"; continue; }
  git -C $M checkout -q -- $P 2>/dev/null
  git -C $M checkout -q --detach ${mesh[$n]} && git -C $G checkout -q --detach ${light[$n]} || { echo "$n: CHECKOUT FAILED"; bad=1; continue; }
  if [ $n = full16 ]; then sed -i 's/^pub(crate) const SMALLEST_GROUP: usize = 4;/pub(crate) const SMALLEST_GROUP: usize = 16;/' $M/$P; grep -q 'SMALLEST_GROUP: usize = 16;' $M/$P || { echo "full16: EDIT FAILED"; bad=1; continue; }; fi
  cd $S; echo "$n: queued $(date +%T)"
  [ -n "$FIRST_SINCE" ] && export LOCK_SINCE="$FIRST_SINCE" || unset LOCK_SINCE; FIRST_SINCE=
  bash $L/build.sh vg-slower cargo build --release -p meshes-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "meshes-examples/vg-stress,scenedb_impl/gpu,scenedb_impl/telemetry" --lib --bin vg_stress > $J/logs/build-$n.log 2>&1; r=$?
  if [ $r != 0 ]; then echo "$n: BUILD FAILED ($r) $(date +%T)"; grep -m5 -E '^error' $J/logs/build-$n.log; bad=1
  else
    R=/d/pulsar-builds/target-7/release; [ -f $R/scenedb_impl.dll ] && [ -f $R/profiling_impl.dll ] || { echo "$n: BUILD FAILED, no implementation libraries"; bad=1; continue; }; mkdir -p $out && cp $R/vg_stress.exe $out/ && { cp $R/*.dll $out/ 2>/dev/null; cp "$(rustc --print sysroot | tr '\\' / )"/bin/std-*.dll $out/ 2>/dev/null
    { echo "variant $n"; echo "pulsar $(git -C $S rev-parse HEAD)"; echo "meshes $(git -C $M rev-parse HEAD) $(git -C $M diff --stat | tail -1)"; echo "lights $(git -C $G rev-parse HEAD)"; } > $out/commit.txt; sha256sum $out/vg_stress.exe | cut -c1-16 >> $out/commit.txt; }
    echo "$n: ready $(date +%T) $(grep -E 'Finished' $J/logs/build-$n.log)"
  fi
  [ $n = full16 ] && git -C $M checkout -q -- $P
done; done
git -C $M checkout -q --detach ${mesh[shad]}; git -C $G checkout -q --detach ${light[shad]}
echo "all done $(date +%T) bad=$bad"; exit $bad
