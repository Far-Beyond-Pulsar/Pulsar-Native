"""compare.py <bar|cathedral>: raw brightness of each side over the path tracer's, red over green, unevenness of 8-pixel blocks against a wide blur (as wall10b.py on the laptop). Standard library only."""
import struct, array, math, sys, os
J='D:/pulsar-builds/jobs/dots/refs/'; O='D:/pulsar-builds/results/dots/'
def load(p):
    d=open(p,'rb').read(); w,h=struct.unpack('<II',d[:8]); a=array.array('f'); a.frombytes(d[8:]); return w,h,a
def fit(o,b): return tuple(int(q*o[0]/2240) for q in b)
def grid(o,b,k):
    w,h,a=o; r=[]
    for y in range(b[1],b[3]-7,8):
        row=[]
        for x in range(b[0],b[2]-7,8):
            v=[]
            for yy in range(y,y+8):
                i=4*(yy*w+x); q=a[i:i+32]; v+=[q[4*j+k]/q[4*j+3] for j in range(8) if q[4*j+3]]
            v=[q for q in v if math.isfinite(q)]; row.append(sum(v)/max(1,len(v)))
        r.append(row)
    return r
def spread(m):
    H,W=len(m),len(m[0]); s=[]
    for y in range(H):
        for x in range(W):
            n=t=0
            for yy in range(max(0,y-9),min(H,y+10)):
                for xx in range(max(0,x-9),min(W,x+10)):
                    g=math.exp(-((yy-y)**2+(xx-x)**2)/50); n+=g; t+=g*m[yy][xx]
            s.append(m[y][x]/(t/n)-1)
    s.sort(); return 100*(sum(q*q for q in s)/len(s))**.5,100*s[int(len(s)*.99)]
mean=lambda m: sum(map(sum,m))/sum(map(len,m))
if sys.argv[1]=='bar':
    B={'wall above the paintings':(265,146,425,166),'wall below the paintings':(265,238,640,262),'wall right of the paintings':(560,150,600,262),'pillar':(608,120,650,262),'whole':(0,0,720,405)}
    R=J+'bar/results/blender165/bar-reference/'; S={'full light':(R+'sums-view62_reference.f32','small-view250_realtime.f32'),'bounced light':(R+'sums-view63_diffuse.f32','small-view23_realtime.f32')}
else:
    B={n:b for n,b in (('left wall',(20,150,480,750)),('right wall',(1760,150,2220,750)),('floor',(300,850,1900,1250)),('altar wall',(970,200,1270,480)),('whole',(0,0,2240,1260)))}
    S={'full light':(J+'cath62/results/dots/cathedral/reference10k/sums-view62_reference.f32','view250_realtime.f32'),'bounced light':(J+'cath63/results/dots/cathedral/reference10k/sums-view63_diffuse.f32','view23_realtime.f32')}
api=sys.argv[2] if len(sys.argv)>2 else 'dx12'
for what,(ref,own) in S.items():
    I={'path tracer':load(ref)}
    for s in ('main','branch'):
        p=f'{O}{sys.argv[1]}-{api}/{s}/{own}'
        if os.path.exists(p): I[s]=load(p)
    print(what,{k:v[:2] for k,v in I.items()})
    for n,b in B.items():
        base=None
        for k,o in I.items():
            z=fit(o,b) if sys.argv[1]!='bar' else b; c=[grid(o,z,i) for i in range(3)]; r,g,u=map(mean,c); l=.2126*r+.7152*g+.0722*u; base=base or l; e=spread(c[0]) if n!='whole' else (0,0)
            print(f'  {n:28} {k:12} red {r:.4f} green {g:.4f} blue {u:.4f} | brightness share {l/base:.2f} | red over green {r/g:.2f} | uneven {e[0]:.1f}% top {e[1]:.0f}%')
