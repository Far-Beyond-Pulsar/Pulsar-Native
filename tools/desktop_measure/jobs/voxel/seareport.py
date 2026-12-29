import re,statistics as S,glob,os
def load(p):
    r={}
    for l in open(p,encoding="utf-8",errors="replace"):
        m=re.match(r"\[voxel_planet/\w+\.(\d+)\] (pass )?(.+?) ([\d.]+)\s*$",l)
        if m: r.setdefault(int(m[1]),{})[("p:" if m[2] else "")+m[3]]=float(m[4])
    return r
D={os.path.basename(os.path.dirname(p)):load(p) for p in sorted(glob.glob("*/flight.txt"))}
for k,v in D.items():
    print(k,len(v),"stops; mean of stops",{n:round(S.mean(x[n] for x in v.values()),2) for n in ("frame_mean_ms","cpu_mean_ms","gpu_mean_ms")},"median stop",round(S.median(x["frame_mean_ms"] for x in v.values()),2),"worst p95",max(x["frame_p95_ms"] for x in v.values()),"worst",max(x["frame_max_ms"] for x in v.values()))
for k,v in D.items():
    if "low" in k:
        ps={}
        for x in v.values():
            for n,t in x.items():
                if n[:2]=="p:": ps[n[2:]]=ps.get(n[2:],0)+t/len(v)
        o=sorted(ps.items(),key=lambda a:-a[1]); print("\n",k,"top",[(n,round(t,2)) for n,t in o[:14]]); print("  water",[(n,round(t,3)) for n,t in o if re.search("water|sea|ocean|caustic|foam|fft",n,re.I)])
