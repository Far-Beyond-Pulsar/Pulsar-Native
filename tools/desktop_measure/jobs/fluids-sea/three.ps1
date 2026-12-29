param($Out,[string[]]$Files)
Add-Type -AssemblyName System.Drawing; $b=[Drawing.Bitmap]::new(650*$Files.Count,360); $g=[Drawing.Graphics]::FromImage($b); $x=0
foreach($f in $Files){$i=[Drawing.Image]::FromFile($f);$g.DrawImage($i,$x,0,640,360);$i.Dispose();$x+=650}; $b.Save($Out)
