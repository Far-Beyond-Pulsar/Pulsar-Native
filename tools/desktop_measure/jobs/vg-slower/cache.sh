#!/usr/bin/env bash
# cache.sh 22|23|23g16: points the museum's cook folder (compiled into every build) at that set
[ -e /d/pulsar-builds/jobs/vg-slower/stop-k2 ] && tr "\0" " " < /proc/$PPID/cmdline | grep -q " k2 " && { echo "k2 stopped: the locks go back to the others first"; exit 1; }
C=/d/pulsar-builds/slots/7/plugins/vendor/meshes/examples/assets/vg_stress/cache; T=/d/pulsar-builds/jobs/vg-slower/cache/$1; mkdir -p $T
if [ -e $C ]; then [ -L $C ] || { echo "$C is a real folder, not mine" >&2; exit 1; }; MSYS2_ARG_CONV_EXCL='*' cmd /c rmdir "$(cygpath -w $C)" || exit 1; fi
MSYS2_ARG_CONV_EXCL='*' cmd /c mklink /J "$(cygpath -w $C)" "$(cygpath -w $T)" > /dev/null && [ -L $C ] && [ "$(readlink -f $C)" = "$(readlink -f $T)" ]
