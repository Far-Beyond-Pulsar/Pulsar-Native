param([string[]]$Folders, [string[]]$Files = @('canal-dry.png','canal-pit.png','canal.png'))
# mean RGB of parts of a picture and the largest difference between pixels side by side or one above the other, 0 to 255
Add-Type -AssemblyName System.Drawing.Common -ErrorAction SilentlyContinue; Add-Type -AssemblyName System.Drawing
$parts = [ordered]@{ 'land left'=@(5,20,35,50); 'land right'=@(65,20,95,50); 'canal'=@(46,20,54,50); 'open sea'=@(5,85,95,98) }
foreach($file in $Files){ foreach($f in $Folders){
  $b=[Drawing.Bitmap]::new("$f\$file"); $w=$b.Width;$h=$b.Height
  $d=$b.LockBits([Drawing.Rectangle]::new(0,0,$w,$h),'ReadOnly','Format32bppArgb'); $a=[byte[]]::new($d.Stride*$h)
  [Runtime.InteropServices.Marshal]::Copy($d.Scan0,$a,0,$a.Length); $st=$d.Stride; $b.UnlockBits($d); $b.Dispose()
  "$file  $(Split-Path $f -Leaf)  ${w}x$h"
  foreach($p in $parts.Keys){ $r=$parts[$p]; $x0=[int]($r[0]*$w/100);$y0=[int]($r[1]*$h/100);$x1=[int]($r[2]*$w/100);$y1=[int]($r[3]*$h/100)
    $s=@(0.0,0.0,0.0);$n=0;$m=0;$at=''
    for($y=$y0;$y -lt $y1;$y++){ for($x=$x0;$x -lt $x1;$x++){ $i=$y*$st+4*$x; $n++
      for($c=0;$c -lt 3;$c++){ $v=[int]$a[$i+$c]; $s[$c]+=$v
        if($x+1 -lt $x1){$q=[Math]::Abs($v-$a[$i+4+$c]); if($q -gt $m){$m=$q;$at="$x,$y"}}
        if($y+1 -lt $y1){$q=[Math]::Abs($v-$a[$i+$st+$c]); if($q -gt $m){$m=$q;$at="$x,$y"}} } } }
    '  {0,-10} mean RGB {1:N1} {2:N1} {3:N1}   largest step {4} at {5}' -f $p,($s[2]/$n),($s[1]/$n),($s[0]/$n),$m,$at } } }
