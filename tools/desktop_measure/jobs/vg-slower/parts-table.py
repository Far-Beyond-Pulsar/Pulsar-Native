# parts-table.py [labels]: median / 95 % / worst of the walks of walkparts
import re,ast,statistics as st,sys
R="D:/pulsar-builds/jobs/vg-slower/runs"; D={}; L=(sys.argv[1] if len(sys.argv)>1 else "p1,p2").split(",")
for l in L:
    for b in("wa","ws","wd"):
        for x in open(f"{R}/{l}-{b}/log.txt",encoding="utf-8",errors="replace"):
            m=re.match(r"FRAME (\S+) (\d+) (\d+) (\S+) (\[.*\])\s*$",x)
            if not m or int(m[2])<3: continue
            g={}
            for k,v in ast.literal_eval(m[5]): g[k]=g.get(k,0)+v
            t=re.search(r"[\d.]+",m[4]); g["TOTAL"]=float(t[0]) if t else 0
            D.setdefault((m[1].split("~")[0],l,b),[]).append(g)
print("columns:"," | ".join(f"{l} {b}" for b in("wa","ws","wd") for l in L))
for v in sorted({q[0] for q in D}):
    print("\n"+v,"frames",[len(D.get((v,l,b),[])) for b in("wa","ws","wd") for l in L]); ks={k for q in D for g in D[q] if q[0]==v for k in g}
    for k in ["TOTAL"]+sorted(k for k in ks if "hadow" in k or k.startswith("Vg")):
        c=[]
        for b in("wa","ws","wd"):
            for l in L:
                s=sorted(g.get(k,0) for g in D[v,l,b]); c.append(f"{st.median(s):.3f}/{s[int(len(s)*.95)]:.3f}/{s[-1]:.3f}")
        print(k+" | "+" | ".join(c))
