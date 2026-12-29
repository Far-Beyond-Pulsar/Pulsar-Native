"""regshare.py <main case folder> <branch case folder>: the bounced light of a gi_cathedral case (mean_indirect.png, 8 bits, sRGB) over the laptop's converged sums, both box-reduced to 320x180, whole and by wall. Standard library only."""
import sys, struct, array; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
lin=[v/12.92 if v<=.04045 else ((v+.055)/1.055)**2.4 for v in (i/255 for i in range(256))]
d=open('D:/pulsar-builds/jobs/dots/refs/cath63/results/dots/cathedral/reference10k/sums-view63_diffuse.f32','rb').read(); W,H=struct.unpack('<II',d[:8]); a=array.array('f'); a.frombytes(d[8:]); print('sums',W,H,'samples a pixel',a[3])
def small(f):
    pw,ph,c,rows=read(f+'/mean_indirect.png'); k=pw//320; assert (pw,ph)==(320*k,180*k),(pw,ph)
    return [[[sum(lin[rows[y*k+j][(x*k+i)*c+q]] for j in range(k) for i in range(k))/k/k for q in range(3)] for x in range(320)] for y in range(180)]
P=[small(f) for f in sys.argv[1:]]; w,h=320,180
R=[[[0,0,0] for _ in range(w)] for _ in range(h)]; N=[[0]*w for _ in range(h)]
for y in range(H):
    r=R[y*h//H]; n=N[y*h//H]
    for x in range(W):
        i=4*(y*W+x); q=a[i+3]
        if q: c=r[x*w//W]; n[x*w//W]+=1; c[0]+=a[i]/q; c[1]+=a[i+1]/q; c[2]+=a[i+2]/q
R=[[[v/max(1,n) for v in c] for c,n in zip(r,m)] for r,m in zip(R,N)]
B={'whole':(0,0,2240,1260),'left wall':(20,150,480,750),'right wall':(1760,150,2220,750),'floor':(300,850,1900,1250),'altar wall':(970,200,1270,480)}
lum=lambda c:.2126*c[0]+.7152*c[1]+.0722*c[2]
for n,b in B.items():
    x0,y0,x1,y1=[round(v*w/2240) for v in b]; k=(x1-x0)*(y1-y0); ref=sum(lum(R[y][x]) for y in range(y0,y1) for x in range(x0,x1))/k; o=[]
    for rows in P:
        t=[[lum(rows[y][x]) for x in range(x0,x1)] for y in range(y0,y1)]; m=sum(map(sum,t))/k
        e=sum(abs(t[y-y0][x-x0]-lum(R[y][x]))/max(lum(R[y][x]),1e-3) for y in range(y0,y1) for x in range(x0,x1))/k; o.append(f'share {m/ref:.3f} (mean relative error {e:.3f})')
    print(f'  {n:11} sums {ref:.5f} | main {o[0]} | branch {o[1]}')
