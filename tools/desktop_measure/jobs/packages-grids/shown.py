"""Where each thing is drawn in the world: local position plus the ship's (the ships do not turn). Usage: shown.py <folder>"""
import sys
def rows(f):
    d={}
    for l in open(f,encoding='utf8',errors='replace'):
        q=l.strip().split('|')
        if q[0].endswith('PROBE'): d.setdefault(q[2],{})[round(float(q[1]),3)]=tuple(map(float,q[3:]))
    return d
def world(d,n,ship):
    return {t:tuple(a+b for a,b in zip(p,d[ship][t])) if ship else p for t,p in d.get(n,{}).items() if not ship or t in d[ship]}
def dist(a,b): return sum((x-y)**2 for x,y in zip(a,b))**.5
def line(n,w):
    if not w: print(f"  {n}: no lines"); return
    k=sorted(w); f=w[k[0]]; print(f"  {n:18} first {tuple(round(v,3) for v in f)} last {tuple(round(v,3) for v in w[k[-1]])} farthest from first {max(dist(f,w[t]) for t in k):.3f} m, {k[0]}..{k[-1]} s")
g=sys.argv[1]
print("dock"); d=rows(g+"/ships-a_dock.txt")
for n,s in (("Ship",None),("Dock Bollard",None),("Tied Crate","Ship"),("Dock Bollard 3",None),("Tied Smooth Crate","Ship"),("Dock Bollard 2",None),("Tied Root Crate",None),("Loose Crate","Ship")): line(n,world(d,n,s))
print("two ships"); d=rows(g+"/ships-c_two_ships.txt")
for a,b,sa,sb in (("Free Crate A","Free Crate B","Free Ship A","Free Ship B"),("Smooth Crate A","Smooth Crate B","Free Ship A","Free Ship B"),("Root Crate A","Root Crate B",None,None)):
    A,B=world(d,a,sa),world(d,b,sb); line(a,A); line(b,B); k=sorted(set(A)&set(B))
    if k:
        x=[dist(A[t],B[t]) for t in k]; print(f"    centres apart {min(x):.4f} to {max(x):.4f} m (2.0 wanted); after tick 2: {min(x[2:]):.4f} to {max(x[2:]):.4f}")
line("Free Crate C",world(d,"Free Crate C","Free Ship A"))
