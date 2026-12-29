param($d)
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;using System.Drawing;using System.Drawing.Imaging;using System.Runtime.InteropServices;
public static class V{
 public static byte[] L(string p){using(var b=new Bitmap(p)){var r=new Rectangle(0,0,b.Width,b.Height);var k=b.LockBits(r,ImageLockMode.ReadOnly,PixelFormat.Format32bppArgb);var a=new byte[k.Stride*b.Height];Marshal.Copy(k.Scan0,a,0,a.Length);b.UnlockBits(k);return a;}}
 public static bool[] M(byte[] c){var m=new bool[c.Length/4];for(int i=0;i<m.Length;i++)m[i]=c[4*i]>100&&c[4*i+1]>100&&c[4*i+2]>100;return m;}
 public static int N(bool[] m){int n=0;foreach(var x in m)if(x)n++;return n;}
 public static int D(byte[] a,byte[] b,bool[] m){int n=0;for(int i=0;i<m.Length;i++)if(m[i]){for(int c=0;c<3;c++)if(Math.Abs(a[4*i+c]-b[4*i+c])>8){n++;break;}}return n;}
}
'@
$v=@{}; Get-ChildItem "$d\impostor_view_*.png" | % { $v[$_.BaseName.Substring(14)]=[V]::L($_.FullName) }
$m=[V]::M($v['154']); $n=[V]::N($m); "mesh pixels (from Coverage picture): $n"
foreach($k in ($v.Keys | ? {$_ -ne 'shaded'} | sort)){ '{0}: a {1:P1}  b {2:P1}' -f $k,([V]::D($v[$k],$v['shaded'],$m)/$n),([V]::D($v[$k],$v['151'],$m)/$n) }
