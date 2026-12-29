import json,statistics as st
R="D:/pulsar-builds/jobs/vg-slower/runs"; V=["hero-canopy","crowd-forest"]
def g(l,b,v): return [json.load(open(f"{R}/{l}-{b}/{v}{s}.json")) for s in("","~2","~3")]
for v in V:
    D={(l,b):g(l,b,v) for l in("s1","s2") for b in("mainmaps","shad22maps")}
    ks=sorted({k for c in D.values() for j in c for k in j["gpu_ms"]}); print("\n"+v+": pass, main s1, main s2, shad22 s1, shad22 s2, diff s1, diff s2")
    m=lambda l,b,k:st.median([j["gpu_ms"].get(k,0) for j in D[l,b]])
    for k in ks:
        x=[m("s1","mainmaps",k),m("s2","mainmaps",k),m("s1","shad22maps",k),m("s2","shad22maps",k)]
        if max(x)>.02 or "hadow" in k: print(k+", "+", ".join(f"{a:.3f}" for a in x)+f", {x[2]-x[0]:+.3f}, {x[3]-x[1]:+.3f}")
    for c in("jobs","clusters_tested","clusters_emitted","selected_triangles"): print(c,[int(st.median([j["vg"][c] for j in D[k]])) for k in D])
    print("TOTAL captures",{k:[round(j["gpu_ms"]["TOTAL"],3) for j in D[k]] for k in D}); 
