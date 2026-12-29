param($d,$o,[string]$ids)
Add-Type -AssemblyName System.Drawing
$n=$ids.Split(','); $c=5; $s=300; $rows=[math]::Ceiling($n.Count/$c)
$b=New-Object Drawing.Bitmap ($c*$s),($rows*($s+24)); $g=[Drawing.Graphics]::FromImage($b); $g.Clear([Drawing.Color]::DimGray); $f=New-Object Drawing.Font 'Segoe UI',11
for($i=0;$i -lt $n.Count;$i++){ $x=($i%$c)*$s; $y=[math]::Floor($i/$c)*($s+24); $g.DrawString("view "+$n[$i],$f,[Drawing.Brushes]::White,$x+4,$y+2)
 $im=[Drawing.Image]::FromFile("$d\impostor_view_$($n[$i]).png"); $g.DrawImage($im,$x,$y+24,$s-2,$s-2); $im.Dispose() }
$b.Save($o); $b.Dispose()
