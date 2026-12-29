exec(open("D:/pulsar-builds/jobs/vg-slower/ms-table.py").read().split("csv=[]")[0])
for v in ("crowd-forest","hero-canopy"):
    for l,b in O:
        s=sorted(sum(x for k,x in g.items() if k.startswith("Vg") and ":" not in k) for g in D[v,l,b]); n=sum(g.get("MeshShadow: clusters",0)>.02 for g in D[v,l,b])
        print(v,b,l,"all VG %.3f/%.3f/%.3f"%(st.median(s),Q(s,.95),s[-1]),"frames with cluster shadows",n,"of",len(s))
print("view,round,build,frame,MeshShadow,clusters,clusters_p95,clusters_worst,VgCullEarly,VgCullLate,VgHizLate,VgRasterEarly,VgRasterLate,VgShade")
for v in ("crowd-forest","hero-canopy"):
    for l,b in O:
        m=lambda k,p=None:(lambda s:"%.3f"%(st.median(s) if p is None else Q(s,p) if p<1 else s[-1]))(sorted(g.get(k,0) for g in D[v,l,b]))
        print(",".join([v,l,b[-1],m("TOTAL"),m("MeshShadow"),m("MeshShadow: clusters"),m("MeshShadow: clusters",.95),m("MeshShadow: clusters",1)]+[m(k) for k in("VgCullEarly","VgCullLate","VgHizLate","VgRasterEarly","VgRasterLate","VgShade")]))
