$p='D:\pulsar-builds\results\gpufixes'; cd $p
./diff.ps1 -Gain 30 -Pairs "$p\B1\hue-off-0\f0029.png|$p\B1\hue-none-0\f0029.png|$p\d-lut.png","$p\B1\hue-off-0\f0029.png|$p\B1\hue-built-0\f0029.png|$p\d-lutb.png"
./sheet.ps1 -Out "$p\s-lut.png" -Cols 2 -W 900 -Items "after, no LUT|$p\B1\hue-off-0\f0029.png","after, LUT asked for, none given|$p\B1\hue-none-0\f0029.png","difference x30: none given|$p\d-lut.png","difference x30: built LUT|$p\d-lutb.png"
Add-Type -AssemblyName System.Drawing
foreach($n in 'off','none','built'){ $b=[System.Drawing.Bitmap]::new("$p\B1\hue-$n-0\f0029.png"); $y=[int]($b.Height*0.665); $o="$n "; foreach($f in 0.15,0.29,0.43,0.56,0.70,0.84){ $c=$b.GetPixel([int]($b.Width*$f),$y); $o+=" $($c.R),$($c.G),$($c.B)" }; $o }
