param($Out, [string[]]$Names, [string[]]$Folders)
Add-Type -AssemblyName System.Drawing
$w=598; $h=364
$s=[System.Drawing.Bitmap]::new($w*$Folders.Count, $h*$Names.Count); $g=[System.Drawing.Graphics]::FromImage($s)
$g.InterpolationMode='HighQualityBicubic'; $f=[System.Drawing.Font]::new('Consolas',12)
for($r=0;$r -lt $Names.Count;$r++){ for($c=0;$c -lt $Folders.Count;$c++){
  $p=Join-Path $Folders[$c] "$($Names[$r]).png"; if(Test-Path $p){ $i=[System.Drawing.Image]::FromFile($p); $g.DrawImage($i,$c*$w,$r*$h,$w,$h); $i.Dispose() }
  $g.DrawString("$(Split-Path $Folders[$c] -Leaf) $($Names[$r])",$f,[System.Drawing.Brushes]::Yellow,$c*$w+4,$r*$h+4) } }
$s.Save($Out); $g.Dispose(); $s.Dispose()
