param($Name, $Log)
# which graphics library and card the running test uses
foreach($n in 1..60){ Start-Sleep 2; $p=Get-Process -Name $Name -ErrorAction SilentlyContinue | Where-Object Path -like 'D:\pulsar-builds\fluids-sea\*' | Select-Object -First 1
  if($p -and (($p.Modules.ModuleName) -match '^(nvoglv64|nvwgf2umx|amdvlk64|amdxc64)')){ Start-Sleep 5
    "pid $($p.Id)", ($p.Modules.ModuleName | Where-Object { $_ -match '^(d3d12|D3D12Core|dxcompiler|vulkan-1|nvoglv64|nvwgf2umx|amdvlk64|amdxc64)\.dll$' } | Sort-Object -Unique), (nvidia-smi pmon -c 1 -s u | Select-String " $($p.Id) ") | Set-Content $Log; break } }
