#!/usr/bin/env bash
# refs.sh, slot 5: the stored reference of the regression case gi_lamp_room with Plugin_GI aa82b4f8 on main: build, bless once, zip the folder. Everything it changed is put back; the checkout goes back to 3893d7e14. Commits nothing.
B=/d/pulsar-builds; O=$B/results/guide/refs; N=aa82b4f886a1997b3db87a8ef73d3ccfac53a029; G=plugins/vendor/gi; cd $B/slots/5 || exit 1; mkdir -p $O; export B O N G
at() { git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q; }
build() { [ -z "$(git status --short)" ] || { echo "slot 5 has changes"; git status --short; return 1; }; git fetch -q origin main; at origin/main || return 1; git -C $G fetch -q origin $N && git -C $G checkout -q --detach $N || return 1
  find $G crates/renderer/helio plugins/vendor/{meshes,lights} -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' -o -name Cargo.toml \) -print | xargs touch
  echo "at $(git log -1 --format='%h %s'), gi $(git -C $G rev-parse --short HEAD)"; just render-regress-build gi_lamp_room > $O/build.log 2>&1 || { grep -E '^error' -A8 $O/build.log | head -30; tail -n 3 $O/build.log; return 1; }; }
export -f at build; bash $B/locks/build.sh dots bash -c build 2>&1 | grep -v '^\[lock'; r=${PIPESTATUS[0]}; echo "refs build: exit $r $(date +%T)"
[ $r = 0 ] && { bash $B/locks/gpu.sh dots just render-regress bless gi_lamp_room --exact --out D:/pulsar-builds/results/guide/refs/out > $O/bless.log 2>&1; r=$?; echo "bless: exit $r"; tail -n 5 $O/bless.log | cut -c1-300; ls -la $G/regression/refs/gi_lamp_room; cp -r $G/regression/refs/gi_lamp_room $O/; (cd $O && python -c "
import zipfile,os
with zipfile.ZipFile('desktop-refs-gi_lamp_room.zip','w',zipfile.ZIP_DEFLATED) as z:
    for d,_,F in os.walk('gi_lamp_room'):
        for f in F: z.write(os.path.join(d,f),'regression/refs/'+os.path.join(d,f).replace(os.sep,'/'))
print(os.path.getsize('desktop-refs-gi_lamp_room.zip'))"); }
git -C $G status --short; [ -e $O/gi_lamp_room ] && git -C $G clean -fdq regression/refs/gi_lamp_room; git -C $G checkout -q -- regression; at 3893d7e14; git status --short; echo "back at $(git log -1 --format=%h)"; exit $r
