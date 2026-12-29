"""dots.py: single bright or dark dots just after a stop. A dot is a pixel (green, 8 bit) at least 24 above (or below) all 8 pixels of the ring 3 pixels away. Counted in frames 0, 1, 4 and 9 after the stop and in the settled picture, and how many of them the settled picture doesn't have within 2 pixels. Standard library only."""
import sys; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
from multiprocessing import Pool
S='D:/pulsar-builds/results/give-back/stops/'; R=((3,0),(-3,0),(0,3),(0,-3),(2,2),(-2,2),(2,-2),(-2,-2))
def dots(p):
    w,h,b,L=read(p); G=[bytes(l[1::b]) for l in L]; o=[set(),set()]
    for y in range(3,h-3):
        g=G[y]; u=G[y-3]; d=G[y+3]; a=G[y-2]; c=G[y+2]
        for x in range(3,w-3):
            v=g[x]
            if v>=g[x-3]+24 and v>=g[x+3]+24 and v>=u[x]+24 and v>=d[x]+24 and v>=a[x-2]+24 and v>=a[x+2]+24 and v>=c[x-2]+24 and v>=c[x+2]+24: o[0].add((x,y))
            elif v+24<=g[x-3] and v+24<=g[x+3] and v+24<=u[x] and v+24<=d[x] and v+24<=a[x-2] and v+24<=a[x+2] and v+24<=c[x-2] and v+24<=c[x+2]: o[1].add((x,y))
    return o
def one(q):
    w,v,s=q; Z=dots(f'{S}{w}-settled-{v}-{s}.png'); r=[]
    for k in (0,1,4,9):
        F=dots(f'{S}{w}-stop-{v}-{s}_{k}.png'); n=[sum(1 for x,y in F[i] if not any((x+i2,y+j) in Z[i] for i2 in range(-2,3) for j in range(-2,3))) for i in (0,1)]; r.append((len(F[0]),n[0],len(F[1]),n[1]))
    return q,r,(len(Z[0]),len(Z[1]))
if __name__=='__main__':
    with Pool(8) as p:
        for q,r,z in p.imap(one,[(w,v,s) for w in('bar','cathedral') for v in('normal','23','250') for s in('before','after')]):
            print('%-10s %-6s %-9s'%q,'| bright (not in settled) / dark (not in settled), frames 0 1 4 9:','; '.join('%d (%d) / %d (%d)'%x for x in r),'| settled %d / %d'%z,flush=True)
