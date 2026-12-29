#!/usr/bin/env bash
# timing.sh <who> <command> [args...]   a timing with the PC to itself: waits until nobody uses the PC, takes quiet.sh, stops Wallpaper Engine's
# wallpaper and starts it again after. It writes to logs/presence.log when someone comes back meanwhile; a run with such a line does not count.
here=$(cd "$(dirname "$0")" && pwd); W="/c/Program Files (x86)/Steam/steamapps/common/wallpaper_engine/wallpaper64.exe"; P=/d/pulsar-builds/logs/presence.log
[ $# -ge 2 ] || { echo "usage: timing.sh <who> <command> [args...]" >&2; exit 64; }; who=$1; shift
free() { pwsh -NoProfile -File D:/pulsar-builds/tools/alone.ps1 "$1"; }
until free 20; do echo "[timing] $who waits, someone uses the PC $(date +%T)"; sleep 100; done
export TIMING_WHO=$who W P; exec bash "$here/quiet.sh" "$who" bash -c '
  had=; tasklist //FI "IMAGENAME eq wallpaper64.exe" 2>/dev/null | grep -q wallpaper64 && { had=1; "$W" -control stop; sleep 3; }
  trap "[ -z \"\$had\" ] || \"\$W\" -control play" EXIT
  ( while kill -0 $$ 2>/dev/null; do o=$(pwsh -NoProfile -File D:/pulsar-builds/tools/alone.ps1 5) || echo "$(date "+%F %T") $TIMING_WHO: $o" >> "$P"; sleep 20; done ) > /dev/null 2>&1 &
  b=$(date "+%F %T"); echo "[timing] starts $b"; "$@"; r=$?; echo "[timing] Parsec connected, % of the card: $(awk -F, -v b="$b" "\$1>=b{n++;s+=\$2;if(\$2>m)m=\$2}END{if(n)printf \"mean %.1f, highest %.1f, %d samples\",s/n,m,n; else printf \"no sample\"}" /d/pulsar-builds/logs/parsec.csv)"; echo "[timing] ends $(date "+%F %T"), exit $r; interruptions in $P: $(grep -c "$TIMING_WHO" "$P" 2>/dev/null)"; exit $r' timing "$@"
