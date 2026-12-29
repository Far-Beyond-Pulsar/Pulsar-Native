"""portaldiff.py: how much the portal pictures of the two builds (X main, D Lights 93) differ, beside how much two runs of one build differ. In steps of 255."""
import sys,os; sys.path.insert(0,"D:/pulsar-builds/tools"); import pngx
O="D:/pulsar-builds/results/lights93/portal-"
def px(p):
    r=pngx.read(p); return r
def rows(r):
    return next(v for v in r if isinstance(v,(bytes,bytearray,list)))
for v in("cube","closeup","rooms","deep","deepclose","row"):
    P={k+n:rows(px(f"{O}{v}-{k}-{n}.png")) for k in"XD" for n in"12" if os.path.exists(f"{O}{v}-{k}-{n}.png")}
    for a,b in(("X1","X2"),("D1","D2"),("X1","D1"),("X2","D2")):
        if a in P and b in P:
            A,B=P[a],P[b]
            if isinstance(A,list): A=b"".join(map(bytes,A)); B=b"".join(map(bytes,B))
            d=[abs(x-y) for x,y in zip(A,B) if x!=y]; print(f"{v} {a} {b}: {100*len(d)/len(A):.3f} % of the values differ, mean {sum(d)/len(A):.4f}, most {max(d,default=0)}, over 3: {sum(x>3 for x in d)}")
