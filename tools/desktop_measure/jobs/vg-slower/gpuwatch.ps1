# gpuwatch.ps1 <exe name> <out>: which card a program uses: its memory per card, sampled until the stop file appears
param($name,$out,$stop)
$cards=@{}; $max=@{}
(Get-Counter '\GPU Adapter Memory(*)\Dedicated Usage').CounterSamples | % { $cards[($_.InstanceName -replace '_phys.*','')]=[int]($_.CookedValue/1MB) }
$c=[Diagnostics.PerformanceCounterCategory]::new('GPU Process Memory')
while(-not (Test-Path $stop)){
  $ids=@(Get-Process -Name $name -ErrorAction SilentlyContinue | % Id)
  if($ids.Count){ try{ foreach($i in $c.GetInstanceNames()){ if($i -match '^pid_(\d+)_(luid_\w+?)_phys' -and $ids -contains [int]$Matches[1]){ $l=$Matches[2]; try{ $v=[Diagnostics.PerformanceCounter]::new('GPU Process Memory','Dedicated Usage',$i,$true).RawValue/1MB; if($v -gt [double]$max[$l]){$max[$l]=$v} }catch{} } } }catch{} }
  Start-Sleep -Milliseconds 100 }
$t=($max.GetEnumerator()|%{ "$($_.Key): $([math]::Round($_.Value,1)) MB (card holds $($cards[$_.Key]) MB in all)" }) -join '; '
"highest memory of the program by card: $t" | Set-Content $out
