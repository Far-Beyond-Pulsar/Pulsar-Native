#!/usr/bin/env bash
# build.sh <P|H|W>, slot 2: the editor of be4eb51f8 with Helio d6a5c26e2 (P), Helio ec89fd027 (H), or H with wgpu 80b7313c in Cargo.lock (W). Kept in kept/editor-fps-<side>. Local only: nothing is committed, the checkout is put back.
B=/d/pulsar-builds; S=$1; LOG=$B/logs/build-phw-$S.log; O=b6afa5d65049700b0ecc09f1c9d51c276b8c679e N=80b7313c7cf3c6b7d565c43523d9341732d863b8
[ $S = P ] && HC=d6a5c26e207f0d34dac60c0432787bb19bcdcf94 || HC=ec89fd0271e8a537a0dcd6c2a65af965eb8d3844; [ -e $B/kept/editor-fps-$S ] && { echo "$S is kept already"; exit 0; }; cd $B/slots/2 || exit 1; : > $LOG
one() { [ -z "$(git status --short)" ] || { echo "slot 2 has changes"; git status --short; return 1; }
  git checkout -q --detach be4eb51f8 && git submodule sync -q --recursive && git submodule update --init --recursive -q && git -C crates/renderer/helio checkout -q --detach $HC && git -C crates/renderer/helio submodule update --init --recursive -q || { echo "checkout failed"; return 1; }
  [ $S != W ] || { [ "$(grep -c $O Cargo.lock)" = 12 ] && sed -i "s/$O/$N/" Cargo.lock || { echo "Cargo.lock does not have the 12 places"; return 1; }; }; cp Cargo.lock $B/logs/phw-$S.lock
  just build-linked >> $LOG 2>&1; r=$?; cmp -s Cargo.lock $B/logs/phw-$S.lock && echo "Cargo.lock as given" || { echo "cargo changed Cargo.lock:"; diff $B/logs/phw-$S.lock Cargo.lock | head -20; }; echo "wgpu in Cargo.lock: old $(grep -c $O Cargo.lock), new $(grep -c $N Cargo.lock)"
  [ $r = 0 ] && grep -q Finished $LOG && bash $B/locks/keep.sh editor-fps $S && { echo "helio $(git -C crates/renderer/helio rev-parse HEAD)"; echo "$S"; } >> $B/kept/editor-fps-$S/commit.txt || r=1
  git checkout -q -- Cargo.lock; git submodule update -q crates/renderer/helio; return $r; }
export -f one; export B S LOG O N HC; bash $B/locks/build.sh phw bash -c one; r=$?; echo "$S: exit $r $(date +%T)"; [ $r = 0 ] || { grep -E '^error' -A12 $LOG | head -60; tail -3 $LOG; }; ( cd $B/slots/2; git status --short ); exit $r
