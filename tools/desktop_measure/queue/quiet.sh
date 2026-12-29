#!/usr/bin/env bash
# quiet.sh <who> <command> [args...]   for measurements: holds both build permits and the GPU, so nothing else from here runs meanwhile.
# Keep it short, everyone waits. Call gpu.sh inside it for each run, one at a time, and never build.sh.
# While it waits it holds nothing. It takes all three at the same moment (lock_wait_all), once they are free and it is its turn.
here=$(cd "$(dirname "$0")" && pwd); . "$here/lock.sh"; lock_usage "$@"; . "$here/env.sh"
who=$1; shift; lock_wait_all "$who"; export LOCK_QUIET=$lock_token
quiet_list() { # <seconds>: "<CPU load>|<name>(<pid>)=<CPU seconds so far>=<CPU seconds within the last <seconds>> ...", for programs from the builds folder (settings.sh) and compilers that run although we hold every lock
  powershell.exe -NoProfile -c '$w=$env:QUEUE_BUILDS_FOLDER; if ($w) { $w=$w.TrimEnd([char]92)+[char]92 }; function L { Get-CimInstance Win32_Process | Where-Object { ($w -and $_.ExecutablePath -and $_.ExecutablePath.StartsWith($w, "OrdinalIgnoreCase")) -or $_.Name -in "cargo.exe","rustc.exe","link.exe","cl.exe","rust-lld.exe" } }; function T($p) { ($p.KernelModeTime + $p.UserModeTime) / 1e7 }; $a=@{}; L | ForEach-Object { $a[$_.ProcessId]=T $_ }; if ('"$1"' -gt 0) { Start-Sleep '"$1"' }; $p=L | ForEach-Object { $t=T $_; $b=0; if ($a.ContainsKey($_.ProcessId)) { $b=$a[$_.ProcessId] }; [string]::Format([cultureinfo]::InvariantCulture, "{0}({1})={2:F2}={3:F2}", ($_.Name -replace " ","_"), $_.ProcessId, $t, ($t-$b)) }; $c=(Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average; "$c|" + ($p -join " ")' 2>/dev/null | tr -d '\r'
}
quiet_say() { # <start list or empty> <list now> <seconds> <words for disturbers>: sorts the programs. One that used almost no CPU only waits
  # (for a lock, usually) and does not spoil a timing; the others do. Limit: 0.05 s at the start check, then 0.5% of one core, at least 0.5 s.
  awk -v a="${1#*|}" -v b="${2#*|}" -v cpu="${2%%|*}" -v s="$3" -v words="$4" 'BEGIN{ n=split(a,x," "); for(i=1;i<=n;i++){ split(x[i],f,"="); was[f[1]]=f[2] }
    n=split(b,x," "); lim=(words ~ /also/)?(s*0.005>0.5?s*0.005:0.5):0.05
    for(i=1;i<=n;i++){ split(x[i],f,"="); u=(words ~ /also/)?f[2]-was[f[1]]:f[3]; t=f[1] " " sprintf("%.1f",u) " s CPU"; if(u>lim) bad=bad (bad?", ":"") t; else ok=ok (ok?", ":"") t }
    printf "CPU %s%%%s%s", cpu, bad?", NOT QUIET, " words ": " bad:"", ok?", only waiting, does not count: " ok:"" }'
}
for i in $(seq ${LOCK_QUIET_TRIES:-4}); do quiet_from=$(quiet_list 2); quiet_text=$(quiet_say "" "$quiet_from" 2 "runs without a lock"); case "$quiet_text" in *"NOT QUIET"*) [ "$i" = "${LOCK_QUIET_TRIES:-4}" ] || sleep 10 ;; *) break ;; esac; done
quiet_t=$(date +%s); echo "[quiet] $who starts $(date +%T), $quiet_text" >&2
"$@"; quiet_rc=$?
echo "[quiet] $who ends $(date +%T), $(quiet_say "$quiet_from" "$(quiet_list 0)" $(( $(date +%s) - quiet_t )) "also running")" >&2
exit $quiet_rc
