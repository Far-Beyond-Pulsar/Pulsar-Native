# passdiff.py <labels> <a> <b> [min ms]: every pass whose median differs, per view
import json,glob,sys,statistics as st,os
R="D:/pulsar-builds/jobs/vg-slower/runs"; L=sys.argv[1].split(","); a,b=sys.argv[2:4]; m=float(sys.argv[4]) if len(sys.argv)>4 else .03
V=["hero-lucy","hero-thai","hero-green-dragon-closeup","hero-canopy","hero-courtyard","crowd-forest","normal-overview"]
def load(x,v):
    d={}
    for l in L:
        for s in ("","~2","~3"):
            p=f"{R}/{l}-{x}/{v}{s}.json"
            if os.path.exists(p):
                g=json.load(open(p))["gpu_ms"]
                for k,t in g.items(): d.setdefault(k,[]).append(t)
    return d
for v in V:
    A,B=load(a,v),load(b,v); o=[]
    for k in set(A)|set(B):
        x,y=A.get(k,[0]),B.get(k,[0]); d=st.median(y)-st.median(x); s=max(max(x)-min(x),max(y)-min(y))
        if abs(d)>=m: o.append((-abs(d),f"{k} {st.median(x):.2f}->{st.median(y):.2f} ({d:+.2f}{'*' if abs(d)>s else ''})"+("" if k in A and k in B else " ONLY ONE")))
    print(f"{v}: "+"; ".join(t for _,t in sorted(o)))
