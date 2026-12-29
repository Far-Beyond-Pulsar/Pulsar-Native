# walk-table.py: median, 95th percentile and worst frame of the walks (frames after the first), both builds and rounds
import re,ast,statistics as st,os
R="D:/pulsar-builds/jobs/vg-slower/runs"; D={}
for l in("m1","m2"):
    for b in("mainwalk","shad22walk"):
        for x in open(f"{R}/{l}-{b}/log.txt",encoding="utf-8",errors="replace"):
            m=re.match(r"FRAME (\S+) (\d+) (\d+) (\S+) (\[.*\])\s*$",x)
            if not m or int(m[2])<3: continue
            g={}
            for k,v in ast.literal_eval(m[5]): g[k]=g.get(k,0)+v
            t=re.search(r"[\d.]+",m[4]); g["TOTAL"]=float(t[0]) if t else None
            D.setdefault((m[1].split("~")[0],l,b),[]).append(g)
for v in("hero-canopy","crowd-forest"):
    print("\n"+v,{f"{l} {b}":len(D[v,l,b]) for l in("m1","m2") for b in("mainwalk","shad22walk")},"frames"); ks={k for q in D for g in D[q] if q[0]==v for k in g}
    f=lambda l,b,k:[g.get(k,0) or 0 for g in D[v,l,b]]
    need=["TOTAL","ShadowMatrix","ShadowDirty","ShadowAtlas","MeshShadow","ShadowAtlasRetire"]
    for k in need+sorted(k for k in ks-set(need) if max(st.median(f(l,b,k)) for l in("m1","m2") for b in("mainwalk","shad22walk"))>.02 or "hadow" in k):
        c=[]
        for l in("m1","m2"):
            for b in("mainwalk","shad22walk"):
                s=sorted(f(l,b,k)); c.append(f"{st.median(s):.3f}/{s[int(len(s)*.95)]:.3f}/{s[-1]:.3f}")
        print(k+" | "+" | ".join(c)+f" | median diff {st.median(f('m1','shad22walk',k))-st.median(f('m1','mainwalk',k)):+.3f} {st.median(f('m2','shad22walk',k))-st.median(f('m2','mainwalk',k)):+.3f}")
