# memlog.ps1 <csv>: every 5 s, memory in use, free memory and compiler processes, until the file <csv>.stop exists
param($csv); "time,free_gb,commit_gb,rustc,link,biggest_gb,cpu" | Set-Content $csv
while(-not (Test-Path "$csv.stop")){ $o=Get-CimInstance Win32_OperatingSystem; $r=@(Get-Process rustc -ErrorAction Ignore); $l=@(Get-Process link,rust-lld -ErrorAction Ignore); $b=(@($r)+@($l) | Measure-Object WorkingSet64 -Maximum).Maximum/1GB
"{0},{1:N1},{2:N1},{3},{4},{5:N1},{6}" -f (Get-Date -Format HH:mm:ss),($o.FreePhysicalMemory/1MB),(($o.TotalVirtualMemorySize-$o.FreeVirtualMemory)/1MB),$r.Count,$l.Count,$b,(Get-CimInstance Win32_Processor).LoadPercentage | Add-Content $csv; Start-Sleep 5 }
