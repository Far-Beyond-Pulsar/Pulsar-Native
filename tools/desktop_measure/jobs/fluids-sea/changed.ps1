param($A,$B,[string]$Part) # share of a part whose summed RGB difference is above 9, as `changed` in the tests
Add-Type -AssemblyName System.Drawing; $p=$Part -split ',' | % {[int]$_}
$a=[Drawing.Bitmap]::new($A);$b=[Drawing.Bitmap]::new($B);$n=0;$c=0
for($y=[int][Math]::Floor($p[1]*$a.Height/100);$y -lt [Math]::Floor($p[3]*$a.Height/100);$y++){for($x=[int][Math]::Floor($p[0]*$a.Width/100);$x -lt [Math]::Floor($p[2]*$a.Width/100);$x++){$u=$a.GetPixel($x,$y);$v=$b.GetPixel($x,$y);$n++
 if([Math]::Abs($u.R-$v.R)+[Math]::Abs($u.G-$v.G)+[Math]::Abs($u.B-$v.B) -gt 9){$c++}}}
"{0:N4}" -f ($c/$n)
