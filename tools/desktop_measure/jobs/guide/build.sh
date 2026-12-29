#!/usr/bin/env bash
# build.sh, slot 5: the GI examples of Pulsar-Native 64e123171 with GI 9ae2d59f7 (before), 584147848 (after), and 584147848 with feature/ of 7b08712 (old: only the lantern room). One after the other in one build place, each kept in kept/guide-<side>. Commits nothing; the checkout goes back to 3893d7e14.
B=/d/pulsar-builds; G=plugins/vendor/gi; cd $B/slots/5 || exit 1
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
side() { local s=$1 c=$2 K=$B/kept/guide-$1 LOG=$B/logs/build-guide-$1.log r R=$(cygpath "$CARGO_TARGET_DIR")/release bins="--bin interior_walk --bin indoor_cathedral_gi --bin lamp_room" f=$G/examples/indoor_cathedral_gi.rs
  [ -e $K/commit.txt ] && return 0; : > $LOG; mkdir -p $K; git -C $G fetch -q origin $c; git -C $G checkout -q --detach $c || return 1
  [ $s = before ] && bins="--bin interior_walk --bin indoor_cathedral_gi"; [ $s = old ] && { bins="--bin lamp_room"; git -C $G rm -rq --cached feature; rm -rf $G/feature; git -C $G checkout -q 7b08712 -- feature || return 1; }
  if [ $s != old ]; then cp $B/jobs/dots/dump-walk.rs $G/examples/interior_walk.rs
    sed -i 's/^\( *\)if dump.is_some() && self.capture.upcoming() + 1 == self.capture.at() {/\1if let Some(display) = dump.as_ref().and_then(|_| renderer.offered(helio_pass_reference::REFERENCE_HANDLE)) { display.keep_tracing(true); }\n&/' $f; grep -q 'keep_tracing(true)' $f || { echo "the edit did not fit"; return 1; }; fi
  find $G -path $G/.git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  echo "$s: $(git log -1 --format=%h), gi $(git -C $G rev-parse --short=9 HEAD), changed: $(git -C $G status --short | wc -l) files"
  cargo build --release --locked -p gi-examples --lib $bins -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu,scenedb_impl/telemetry >> $LOG 2>&1; r=$?; grep -E 'Compiling helio-pass-gi|Compiling helio-gi-api|Compiling gi-examples' $LOG
  [ $r = 0 ] && { for x in $(echo $bins | sed 's/--bin//g'); do cp $R/$x.exe $K/; done; cp $R/*_dylib.dll $R/{scenedb,profiling}_{api,impl}.dll $K/ && echo "$(git rev-parse HEAD) gi $c" > $K/commit.txt; } || grep -E '^error' -A8 $LOG | head -40
  git -C $G reset -q --hard; return $r; }
one() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin 64e12317112fdb0fb558dd1657e8586d81c53761; at 64e12317112fdb0fb558dd1657e8586d81c53761 || { echo "checkout failed"; at 3893d7e14; return 1; }
  local r=0; side before 9ae2d59f7040cd2a2a1b4c9ca09573831dc5512c && side after 584147848592ef02163a4a2ea4718d192108596f || r=1; side old 584147848592ef02163a4a2ea4718d192108596f || echo "old did not build"
  at 3893d7e14; git status --short; echo "back at $(git log -1 --format=%h)"; return $r; }
export -f one at side; export B G; bash $B/locks/build.sh dots bash -c one 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "guide builds: exit $r $(date +%T)"; exit $r
