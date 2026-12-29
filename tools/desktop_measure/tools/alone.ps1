# alone.ps1 [seconds]: is this PC free for a timing? Watches for keyboard and mouse input. Exit 0 free, 1 not. Prints why.
# Parsec may stay connected: its share of the graphics card goes to logs/parsec.csv at every check (time,parsec %,idle s).
param([int]$seconds=20)
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class In { [StructLayout(LayoutKind.Sequential)] struct L { public uint s; public uint t; } [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref L l); [DllImport("kernel32.dll")] static extern uint GetTickCount(); public static uint Last(){ L l=new L(); l.s=8; GetLastInputInfo(ref l); return l.t; } public static uint Now(){ return GetTickCount(); } }
'@
$a=[In]::Last(); $now=[In]::Now()
$g=(Get-Counter '\GPU Engine(*)\Utilization Percentage' -SampleInterval $seconds -MaxSamples 1 -ErrorAction Ignore).CounterSamples | Where-Object CookedValue -gt 0.05
$use=@{}; $g | ForEach-Object { if($_.InstanceName -match 'pid_(\d+)'){ $use[$matches[1]]+=$_.CookedValue } }
$parsec=0; Get-Process parsecd -ErrorAction Ignore | ForEach-Object { $parsec+=$use["$($_.Id)"] }
$b=[In]::Last(); $idle=[int]([long]$now-[long]$a)/1000
$top=($use.GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 5 | ForEach-Object { "{0} {1:N1}%" -f (Get-Process -Id $_.Key -ErrorAction Ignore).Name,$_.Value }) -join ', '
$why=@(); if($a -ne $b){$why+='someone used the keyboard or mouse'}
Add-Content D:/pulsar-builds/logs/parsec.csv ("{0:yyyy-MM-dd HH:mm:ss},{1:N1},{2}" -f (Get-Date),$parsec,$idle) -ErrorAction Ignore
"idle ${idle}s; Parsec $([math]::Round($parsec,1))%; graphics card: $top"; if($why){ 'NOT FREE: '+($why -join '; '); exit 1 }; 'free'; exit 0
