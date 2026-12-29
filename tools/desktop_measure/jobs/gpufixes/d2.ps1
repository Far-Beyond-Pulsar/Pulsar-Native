$p='D:\pulsar-builds\results\gpufixes'; cd $p
$i=@(); foreach($v in 'A1','B1'){ foreach($f in '0399','0400','0401'){ $i+="$(@{A1='before';B1='after'}[$v]) frame $f|$p\$v\jitter-move\f$f.png|320,320,96,64" } }
./sheet.ps1 -Out "$p\s-j400.png" -Cols 3 -W 480 -Items $i
./sheet.ps1 -Out "$p\s-m60b.png" -Cols 2 -W 1000 -Items "before, motion blur|$p\A1\motion-60-blur\f0025.png","after, motion blur|$p\B1\motion-60-blur\f0025.png","difference x8|$p\d-m60b.png","difference x8, no blur|$p\d-m60.png"
./sheet.ps1 -Out "$p\s-m60.png" -Cols 2 -W 1000 -Items "before, 60 m/s back|$p\A1\motion-60\f0025.png","after|$p\B1\motion-60\f0025.png","before, 5 m/s back|$p\A1\motion-5\f0025.png","after|$p\B1\motion-5\f0025.png"
