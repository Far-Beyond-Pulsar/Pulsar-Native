Add-Type -AssemblyName System.Drawing
$c='D:/pulsar-builds/captures/fluid-gas-dx12/'; $b=[Drawing.Bitmap]::new(1500,1130); $g=[Drawing.Graphics]::FromImage($b); $g.InterpolationMode='NearestNeighbor'
$i=0; foreach($s in @(@('smoke-clear',120,90,250,187),@('smoke-shut',120,90,250,187),@('smoke-open',200,90,250,187),@('fire-burning',195,150,250,187))){ $p=[Drawing.Image]::FromFile("$c$($s[0]).png")
 $g.DrawImage($p,[Drawing.Rectangle]::new(750*($i%2),565*[Math]::Floor($i/2),745,560),[Drawing.Rectangle]::new($s[1],$s[2],$s[3],$s[4]),'Pixel'); $p.Dispose(); $i++ }
$b.Save('D:/pulsar-builds/fluids-sea/sheets/zoom-gas.png')
$p=[Drawing.Bitmap]::new($c+'fire-burning.png'); foreach($y in 180,200,220,240,260,280,290,300){ $v=$p.GetPixel(320,$y); "fire x320 y$y $($v.R) $($v.G) $($v.B)" }
