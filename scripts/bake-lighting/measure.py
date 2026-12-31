"""measure.py <folder> <name>...: median sRGB of fixed patches of each picture, and bright outlier counts. Standard library only."""
import sys,struct,zlib,statistics as st
def load(p):
    b=open(p,'rb').read(); i=8; d=b''
    while i<len(b):
        n,t=struct.unpack('>I4s',b[i:i+8]); c=b[i+8:i+8+n]; i+=12+n
        if t==b'IHDR': W,H,bd,ct=struct.unpack('>IIBB',c[:10])
        if t==b'IDAT': d+=c
    r=zlib.decompress(d); k={2:3,6:4}[ct]; s=W*k; out=[]; prev=bytearray(s); q=0
    for y in range(H):
        f=r[q]; l=bytearray(r[q+1:q+1+s]); q+=1+s
        if f==1:
            for x in range(k,s): l[x]=(l[x]+l[x-k])&255
        elif f==2:
            for x in range(s): l[x]=(l[x]+prev[x])&255
        elif f==3:
            for x in range(s): l[x]=(l[x]+(((l[x-k] if x>=k else 0)+prev[x])>>1))&255
        elif f==4:
            for x in range(s):
                a=l[x-k] if x>=k else 0; u=prev[x]; c=prev[x-k] if x>=k else 0; e=a+u-c; pa,pb,pc=abs(e-a),abs(e-u),abs(e-c)
                l[x]=(l[x]+(a if pa<=pb and pa<=pc else u if pb<=pc else c))&255
        out.append(l); prev=l
    return out,k
P={'red wall':(100,300,250,500),'back wall mid':(650,250,800,420),'back wall right':(1130,250,1230,420),'ceiling mid':(700,60,900,120),'pillar front':(440,300,540,600),'crate front':(360,790,570,880),'crate side':(605,780,632,850),'green wall':(1300,250,1450,500),'floor left':(150,740,320,860),'floor back':(640,640,800,700),'sunlit floor':(850,800,1200,880),'wall top strip':(500,154,1200,160)}
for n in sys.argv[2:]:
    im,k=load(f'{sys.argv[1]}/{n}.png'); print(n)
    for a,(x0,y0,x1,y1) in P.items():
        v=[[im[y][x*k+c] for y in range(y0,y1,2) for x in range(x0,x1,2)] for c in range(3)]
        print(f'  {a:16}',*[f'{st.median(c):4.0f}' for c in v],'  green 5th/95th pct',sorted(v[1])[len(v[1])//20],sorted(v[1])[-len(v[1])//20])
