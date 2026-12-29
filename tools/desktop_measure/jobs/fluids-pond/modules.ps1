param($Log)
# which graphics library the running harness loaded
foreach($n in 1..60){ Start-Sleep 2; $p=Get-Process voxel_editor_harness -ErrorAction SilentlyContinue | Where-Object Path -like 'D:\pulsar-builds\target-6\*'
  $m=$p.Modules.ModuleName | Where-Object { $_ -match '^(d3d12|D3D12Core|dxcompiler|vulkan-1|nvoglv64|nvwgf2umx)\.dll$' }
  if($m){ Start-Sleep 5; $p.Modules.ModuleName | Where-Object { $_ -match '^(d3d12|D3D12Core|dxcompiler|vulkan-1|nvoglv64|nvwgf2umx)\.dll$' } | Sort-Object -Unique | Set-Content $Log; break } }
