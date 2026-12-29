# mkcsv.py <round label>: one line per build and view, median of the 3 captures, passes above 0.02 ms in any build of that round
# with a second word: without the parts of passes ("Denoise direct_...: x", "Direct: x"), whose sum the pass itself has
import json,os,sys,glob,statistics as st
R="D:/pulsar-builds/jobs/vg-slower/runs"; l=sys.argv[1]
V=["hero-lucy","hero-thai","hero-green-dragon-closeup","hero-canopy","hero-courtyard","crowd-forest","normal-overview"]
O=["main","char0","char","full","full16","shad","shad22","cells"]+["k"+c for c in "abcdefghijklmnopqrz"]
B=sorted((os.path.basename(d)[len(l)+1:] for d in glob.glob(f"{R}/{l}-*")),key=lambda b:(O.index(b.split("@")[0]) if b.split("@")[0] in O else 99,b))
D={}; P=[]
for b in B:
    for v in V:
        J=[json.load(open(p)) for s in ("","~2","~3") if os.path.exists(p:=f"{R}/{l}-{b}/{v}{s}.json")]
        if not J: continue
        ks=[k for j in J for k in j["gpu_ms"]]
        g={k:st.median([j["gpu_ms"].get(k,0) for j in J]) for k in ks}
        D[b,v]=(g,[st.median([j["vg"][c] for j in J]) for c in ("jobs","clusters_tested","clusters_emitted","selected_triangles")]+([st.median([j["vg"]["waves"][w] for j in J]) for w in ("worked","idle","longest")] if J[0]["vg"].get("waves") else []))
        for k in g:
            if k not in P: P.append(k)
P=[k for k in sorted(P) if k not in("TOTAL","__graph_graphics","__graph_compute") and any(g.get(k,0)>.02 for g,_ in D.values())]
if len(sys.argv)>2: P=[k for k in P if k.startswith("Vg") or not(":" in k)]
q=lambda s:'"'+s+'"' if "," in s else s
print(",".join(["build","round","view","total"]+[q(p) for p in P]+["jobs","tested","emitted","triangles"]+(["worked","idle","longest"] if any(len(c)>4 for _,c in D.values()) else [])))
for (b,v),(g,c) in D.items(): print(",".join([b,l,v,f"{g['TOTAL']:.3f}"]+[f"{g.get(p,0):.3f}" for p in P]+[str(int(x)) for x in c]))
