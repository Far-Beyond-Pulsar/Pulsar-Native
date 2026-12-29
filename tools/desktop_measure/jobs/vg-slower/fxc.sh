#!/usr/bin/env bash
# fxc.sh: inside build.sh, CPU only, 45 minutes at most: the cull shader through FXC at shad22 and at main
J=/d/pulsar-builds/jobs/vg-slower; K=/d/pulsar-builds/kept; S=/d/pulsar-builds/slots/7; cd $S
fxc() { l=$1; k=$K/vg-tests-$l-geometry; t=$J/tmp-fxc-$l; mkdir -p $t; line=$(grep 'vg-cull|shader_validation$' $k/list.txt); IFS='|' read -r e d n <<< "$line"; s=$(date +%s)
  (cd $d && TMP=$(cygpath -w $t) TEMP=$(cygpath -w $t) PATH="$k:$PATH" timeout 2700 $k/$e --exact cull_shader_compiles_under_fxc) > $J/logs/fxc-$l.log 2>&1 < /dev/null; echo "fxc at $l: exit $?, $(( $(date +%s)-s )) s, $(grep '^test result' $J/logs/fxc-$l.log)"; }
fxc shad22 & fxc main & wait; echo "fxc done $(date +%T)"
