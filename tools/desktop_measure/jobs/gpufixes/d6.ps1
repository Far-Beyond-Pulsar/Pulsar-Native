$p='D:/pulsar-builds/results/gpufixes'; cd $p
$i=@(); foreach($h in 0,60,180){ foreach($v in 'A1','B1'){ $i+="$(@{A1='Before';B1='After'}[$v]): hue shift $h degrees|$p/$v/hue-off-$h/f0029.png|60,130,1150,430" } }
./sheet.ps1 -Out "$p/pr/helio-519-hue-shift.png" -Cols 2 -W 900 -Items $i
./sheet.ps1 -Out "$p/pr/helio-519-empty-lut.png" -Cols 2 -W 900 -Items "Before: LUT on, none given|$p/A1/hue-none-0/f0029.png|60,130,1150,430","After|$p/B1/hue-none-0/f0029.png|60,130,1150,430"
./sheet.ps1 -Out "$p/pr/helio-519-walking-backwards.png" -Cols 2 -W 900 -Items "Before: backwards at 60 m/s, motion blur on|$p/A1/motion-60-blur/f0025.png","After|$p/B1/motion-60-blur/f0025.png","Same frame without motion blur, before|$p/A1/motion-60/f0025.png","Same frame without motion blur, after|$p/B1/motion-60/f0025.png"
./sheet.ps1 -Out "$p/pr/fog-61-same-picture.png" -Cols 2 -W 900 -Items "Before: volumetric fog, 2048 lights|$p/A1/fog-vulkan-many/f0059.png","After: every pixel is the same|$p/B1/fog-vulkan-many/f0059.png"
