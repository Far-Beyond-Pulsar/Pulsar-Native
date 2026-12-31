"""tsr_grid.py <levels folder of a tsr_552_levels.sh run>: the steps between neighbours by their place in a tile of 16 output
pixels (8 input texels at Performance), each side of a pair and its repeat. A tile seam stands out at place 15."""
import sys, zlib, struct
def read(p):
    d=open(p,'rb').read(); i=8; z=b''
    while i<len(d):
        n,t=struct.unpack('>I4s',d[i:i+8]); c=d[i+8:i+8+n]
        if t==b'IHDR': w,h,bit,col=struct.unpack('>IIBB',c[:10])
        if t==b'IDAT': z+=c
        i+=12+n
    b={2:3,6:4,0:1}[col]; assert bit==8; s=w*b; r=zlib.decompress(z); prev=bytearray(s); out=[]
    for y in range(h):
        f=r[y*(s+1)]; l=bytearray(r[y*(s+1)+1:(y+1)*(s+1)])
        if f==1:
            for x in range(b,s): l[x]=(l[x]+l[x-b])&255
        elif f==2:
            for x in range(s): l[x]=(l[x]+prev[x])&255
        elif f==3:
            for x in range(s): l[x]=(l[x]+(((l[x-b] if x>=b else 0)+prev[x])>>1))&255
        elif f==4:
            for x in range(s):
                a=l[x-b] if x>=b else 0; u=prev[x]; c=prev[x-b] if x>=b else 0; p=a+u-c; pa,pb,pc=abs(p-a),abs(p-u),abs(p-c)
                l[x]=(l[x]+(a if pa<=pb and pa<=pc else u if pb<=pc else c))&255
        out.append(l); prev=l
    return w,h,b,out
root = sys.argv[1]
def profile(path):
    w, h, b, rows = read(path)
    g = [r[1::b] for r in rows]
    across, down = [0.0] * 16, [0.0] * 16
    for y in range(h // 16 * 16 - 16):
        a, n = g[y], g[y + 1]
        for x in range(w // 16 * 16 - 16):
            across[x % 16] += abs(a[x] - a[x + 1])
            down[y % 16] += abs(a[x] - n[x])
    return [[v * 16 / sum(p) for v in p] for p in (across, down)]
for level in ("forest_sets", "forest", "impostors"):
    for quality, kind in (("performance", "strafe"), ("native", "strafe"), ("performance", "still")):
        for side in ("before", "before2", "after", "after2"):
            across, down = profile(f"{root}/{side}/{level}/{quality}/{kind}/15.png")
            print(level, quality, kind, side, "across", " ".join(f"{v:.2f}" for v in across), "| down", " ".join(f"{v:.2f}" for v in down), flush=True)
