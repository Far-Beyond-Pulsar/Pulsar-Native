param($Out, [string[]]$Names) # each picture as Vulkan | DX12, one row per name
Add-Type -AssemblyName System.Drawing
$c='D:/pulsar-builds/captures/fluid-gas-'; $b=[Drawing.Bitmap]::new(1290,370*$Names.Count); $g=[Drawing.Graphics]::FromImage($b)
$y=0; foreach($n in $Names){ $x=0; foreach($a in 'vulkan','dx12'){ $i=[Drawing.Image]::FromFile("$c$a/$n.png"); $g.DrawImage($i,$x,$y,640,360); $i.Dispose(); $x+=650 }; $y+=370 }
$b.Save($Out); $g.Dispose(); $b.Dispose()
