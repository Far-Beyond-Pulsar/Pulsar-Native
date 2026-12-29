# diff.ps1 -Pairs "a.png|b.png[|out.png]",... -Gain 8 : worst 16x16 tile (mean abs channel difference) and its place; amplified difference picture
param([string[]]$Pairs,[int]$Gain=8)
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;using System.Drawing;using System.Drawing.Imaging;using System.Runtime.InteropServices;
public static class D{ static byte[] R(string p,out int w,out int h){var b=new Bitmap(p);w=b.Width;h=b.Height;var d=b.LockBits(new Rectangle(0,0,w,h),ImageLockMode.ReadOnly,PixelFormat.Format32bppArgb);var a=new byte[w*h*4];Marshal.Copy(d.Scan0,a,0,a.Length);b.UnlockBits(d);return a;}
public static string Run(string p,string q,string o,int gain){int w,h;var a=R(p,out w,out h);var b=R(q,out w,out h);var c=new byte[a.Length];int tw=(w+15)/16,th=(h+15)/16;var t=new double[tw*th];double s=0;for(int y=0;y<h;y++)for(int x=0;x<w;x++){int i=(y*w+x)*4;int e=0;for(int k=0;k<3;k++){int d=Math.Abs(a[i+k]-b[i+k]);e+=d;c[i+k]=(byte)Math.Min(255,d*gain);}c[i+3]=255;s+=e/3.0;t[y/16*tw+x/16]+=e/768.0;}
var idx=new int[t.Length];for(int i=0;i<idx.Length;i++)idx[i]=i;Array.Sort(idx,(x,y)=>t[y].CompareTo(t[x]));string r=(s/w/h).ToString("F4");for(int i=0;i<5;i++)r+=string.Format(" | {0},{1}: {2:F1}",idx[i]%tw*16,idx[i]/tw*16,t[idx[i]]);
if(o!=""){var m=new Bitmap(w,h,PixelFormat.Format32bppArgb);var d=m.LockBits(new Rectangle(0,0,w,h),ImageLockMode.WriteOnly,PixelFormat.Format32bppArgb);Marshal.Copy(c,0,d.Scan0,c.Length);m.UnlockBits(d);m.Save(o);}return r;}}
'@
foreach($p in $Pairs){$x=$p -split '\|';"$($x[0]) $($x[1]): "+[D]::Run($x[0],$x[1],$(if($x.Count -gt 2){$x[2]}else{''}),$Gain)}
