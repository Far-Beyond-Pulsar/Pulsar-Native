# ms-table.py: walks of M and S. median/95 %/worst per run, CSV with medians, and paired frames
import re,ast,statistics as st,sys,json,glob
R="D:/pulsar-builds/jobs/vg-slower/runs"; D={}; O=[("q1","walkM"),("q1","walkS"),("q2","walkS"),("q2","walkM")]
for l,b in O:
    for x in open(f"{R}/{l}-{b}@26/log.txt",encoding="utf-8",errors="replace"):
        m=re.match(r"FRAME (\S+) (\d+) (\d+) (\S+) (\[.*\])\s*$",x)
        if not m or int(m[2])<3: continue
        g={}
        for k,v in ast.literal_eval(m[5]): g[k]=g.get(k,0)+v
        t=re.search(r"[\d.]+",m[4]); g["TOTAL"]=float(t[0]) if t else 0
        D.setdefault((m[1].split("~")[0],l,b),[]).append(g)
Q=lambda s,p:s[min(len(s)-1,int(len(s)*p))]
csv=[]
for v in sorted({q[0] for q in D}):
    print("\n"+v,"frames",[len(D.get((v,l,b),[])) for l,b in O]); print("pass | "+" | ".join(f"{b[-1]} {l}" for l,b in O)+" | M both | S both")
    ks=sorted({k for q in D if q[0]==v for g in D[q] for k in g})
    for k in ["TOTAL"]+ks:
        if k=="TOTAL" and ks.count(k) and k in csv: continue
        c=[];p={}
        for l,b in O:
            s=sorted(g.get(k,0) for g in D[v,l,b]); p.setdefault(b,[]).extend(s); c.append(f"{st.median(s):.3f}/{Q(s,.95):.3f}/{s[-1]:.3f}"); csv.append((v,l,b,k,st.median(s),Q(s,.95),s[-1]))
        a=[]
        for b in("walkM","walkS"): s=sorted(p[b]); a.append((st.median(s),Q(s,.95),s[-1],sum(s)/len(s)))
        if "hadow" in k or k.startswith("Vg") or k=="TOTAL" or abs(a[0][0]-a[1][0])>.03 or abs(a[0][3]-a[1][3])>.03:
            print(k+" | "+" | ".join(c)+" | "+" | ".join("%.3f/%.3f/%.3f mean %.3f"%x for x in a))
import collections
w=open("D:/pulsar-builds/jobs/vg-slower/ms.csv","w"); w.write("view,round,build,pass,median,p95,worst\n")
seen=set()
for r in csv:
    if r[:4] in seen: continue
    seen.add(r[:4]); w.write("%s,%s,%s,\"%s\",%.3f,%.3f,%.3f\n"%r)
