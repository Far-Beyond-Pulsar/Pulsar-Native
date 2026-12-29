# sheet.ps1 -Out x.png -Cols 2 -W 640 -Items "label|path[|x,y,w,h]", ...   pictures side by side with labels
param([string]$Out,[int]$Cols=2,[int]$W=640,[string[]]$Items)
Add-Type -AssemblyName System.Drawing
$cells=@(); foreach($i in $Items){ $p=$i -split '\|'; $img=[System.Drawing.Image]::FromFile($p[1]); $r=if($p.Count -gt 2){ $n=$p[2] -split ','; [System.Drawing.Rectangle]::new($n[0],$n[1],$n[2],$n[3]) } else { [System.Drawing.Rectangle]::new(0,0,$img.Width,$img.Height) }; $cells+=,@($p[0],$img,$r) }
$h=[int]($W*$cells[0][2].Height/$cells[0][2].Width); $top=26; $rows=[math]::Ceiling($cells.Count/$Cols)
$b=[System.Drawing.Bitmap]::new($Cols*($W+4)-4,$rows*($h+$top)); $g=[System.Drawing.Graphics]::FromImage($b); $g.Clear([System.Drawing.Color]::FromArgb(24,24,24))
$g.InterpolationMode= if($cells[0][2].Width -lt $W){'NearestNeighbor'}else{'HighQualityBicubic'}; $g.PixelOffsetMode='Half'; $f=[System.Drawing.Font]::new('Segoe UI',11)
for($k=0;$k -lt $cells.Count;$k++){ $x=($k%$Cols)*($W+4); $y=[math]::Floor($k/$Cols)*($h+$top); $g.DrawString($cells[$k][0],$f,[System.Drawing.Brushes]::White,$x+4,$y+3); $g.DrawImage($cells[$k][1],[System.Drawing.Rectangle]::new($x,$y+$top,$W,$h),$cells[$k][2],'Pixel') }
$b.Save($Out); $g.Dispose(); $b.Dispose()
