$p='D:/pulsar-builds/results/gpufixes'; cd $p
$f=(Get-ChildItem "$p/A1/fog-vulkan-many/*.png")[0].Name
./sheet.ps1 -Out "$p/sheets/1-fog.png" -Cols 2 -W 900 -Items "before: fog, 256 lights, high quality (Vulkan)|$p/A1/fog-vulkan-q1/$f","after|$p/B1/fog-vulkan-q1/$f","before: fog, 2048 lights (DX12)|$p/A1/fog-dx12-many/$f","after|$p/B1/fog-dx12-many/$f"
./sheet.ps1 -Out "$p/sheets/3-jitter.png" -Cols 2 -W 900 -Items "before: TSR, still camera, frame 200|$p/A1/jitter-still/f0200.png","after|$p/B1/jitter-still/f0200.png","before: TSR, slow camera, frame 400|$p/A1/jitter-move/f0400.png","after|$p/B1/jitter-move/f0400.png"
$c='200,250,240,135'
./sheet.ps1 -Out "$p/sheets/4-motion.png" -Cols 2 -W 900 -Items "before: backwards 60 m/s, motion blur|$p/A1/motion-60-blur/f0025.png","after|$p/B1/motion-60-blur/f0025.png","before: left wall edge, close up|$p/A1/motion-60-blur/f0025.png|$c","after|$p/B1/motion-60-blur/f0025.png|$c","before: same place without blur|$p/A1/motion-60/f0025.png|$c","after|$p/B1/motion-60/f0025.png|$c"
