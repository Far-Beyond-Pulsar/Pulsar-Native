#!/usr/bin/env bash
# polite.sh <command> [args...]   my quiet.sh: waits while the file letpass is there (somebody's short tests go first), and once the run has waited 55 minutes (after 60 it would hold up every GPU job) it leaves the line while others' GPU runs wait there, then takes its old place again; at most three times
J=/d/pulsar-builds/jobs/editor-fps; L=/d/pulsar-builds/locks; Q=$L/queue-gpu; since=${LOCK_SINCE:-$(date '+%F %T')}; unset LOCK_SINCE; m=$(mktemp -d); n=0; p=
end() { trap - TERM INT; [ -z "$p" ] || { kill $p 2>/dev/null; wait $p; }; rm -rf $m; exit 143; }; trap end TERM INT
others() { local f; for f in $Q/*; do [ -e "$f" ] || continue; read -r w < "$f" 2>/dev/null; case $w in editor-fps*) ;; *gpu) [ $(( $(date +%s) - $(stat -c %Y "$f" 2>/dev/null || echo 0) )) -gt 60 ] || echo "$f" ;; esac; done; }
while :; do
  while [ -e $J/letpass ]; do sleep 5 & wait $!; done
  LOCK_SINCE=$since bash $L/quiet.sh editor-fps bash -c 'touch "$0/on"; "$@"; r=$?; echo $r > "$0/rc"; exit $r' $m "$@" & p=$!
  while kill -0 $p 2>/dev/null && [ ! -e $m/on ]; do
    if [ $n -lt 3 ] && [ $(( $(date +%s) - $(date -d "$since" +%s) )) -gt 3300 ] && w=$(others) && [ -n "$w" ]; then
      kill $p; wait $p; [ ! -e $m/on ] || break; p=; n=$((n+1)); echo "[polite] out of the line $(date +%T) for: $(cat $w 2>/dev/null | paste -sd';')" >&2
      for f in $w; do while [ -e "$f" ] && [ $(( $(date +%s) - $(stat -c %Y "$f" 2>/dev/null || echo 0) )) -le 60 ]; do sleep 5 & wait $!; done; done; sleep 5 & wait $!; continue 2; fi
    sleep 3 & wait $!; done
  wait $p; r=$?; p=; [ ! -e $m/rc ] || r=$(cat $m/rc); rm -rf $m; exit $r
done
