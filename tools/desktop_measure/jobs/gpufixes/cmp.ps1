$r='D:/pulsar-builds/results/gpufixes/bake'
foreach($a in 'dx12','vulkan'){ & D:/pulsar-builds/results/gpufixes/diff.ps1 -Pairs "$r/cathedral-$a/pvs-old-cache/f.png|$r/cathedral-$a/nopvs/f.png","$r/cathedral-$a/nopvs/f.png|$r/cathedral-$a/nopvs-again/f.png","$r/cathedral-$a/pvs-old-cache/f.png|$r/cathedral-$a/pvs-second-start/f.png" }
& D:/pulsar-builds/results/gpufixes/diff.ps1 -Pairs "$r/cathedral-dx12/old-build/f.png|$r/cathedral-dx12/nopvs/f.png"
Add-Type -AssemblyName System.Drawing
$p=@(@('Before: main, baked visibility',"$r/cathedral-dx12/old-build/f.png"),@('Pull request 9, baked visibility',"$r/cathedral-dx12/pvs-old-cache/f.png"),@('Pull request 9, no baked visibility',"$r/cathedral-dx12/nopvs/f.png"))
$W=900;$H=960;$o=New-Object Drawing.Bitmap ($W*3+40),($H+60);$g=[Drawing.Graphics]::FromImage($o);$g.Clear([Drawing.Color]::FromArgb(24,24,24));$f=New-Object Drawing.Font 'Segoe UI',24
for($i=0;$i -lt 3;$i++){$b=[Drawing.Image]::FromFile($p[$i][1]);$g.DrawImage($b,(New-Object Drawing.Rectangle ($i*($W+20)),60,$W,$H),(New-Object Drawing.Rectangle 660,0,600,640),[Drawing.GraphicsUnit]::Pixel);$g.DrawString($p[$i][0],$f,[Drawing.Brushes]::White,[single]($i*($W+20)+10),[single]8);$b.Dispose()}
$o.Save("$r/cathedral-compare-dx12.png");$o.Dispose()
