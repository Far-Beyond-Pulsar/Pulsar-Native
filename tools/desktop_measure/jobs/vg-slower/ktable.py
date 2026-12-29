# ktable.py <rounds>: each setting against ka of the same round, mean of 7 views and per view
import json,sys,statistics as st
R="D:/pulsar-builds/jobs/vg-slower/runs"; V="hero-lucy hero-thai hero-green-dragon-closeup hero-canopy hero-courtyard crowd-forest normal-overview".split(); S=__import__("os").environ.get("KS","abcdefjiklh")
def cap(l,s,v): return [json.load(open(f"{R}/{l}-k{s}/{v}{x}.json")) for x in("","~2","~3")]
K=["TOTAL","VgCullEarly","VgCullLate","VgRasterEarly","VgRasterEarly: compute, one-sided","VgRasterEarly: compute, two-sided and cut-out","VgRasterEarly: hardware, cut-out","VgRasterEarly: hardware, one-sided","VgRasterLate"]
for l in sys.argv[1].split(","):
    D={(s,v):cap(l,s,v) for s in S for v in V}
    m=lambda s,v,k:sum(st.median([j["gpu_ms"].get(q,0) for j in D[s,v]]) for q in(k if isinstance(k,tuple) else (k,)))
    for k in K+[("VgRasterEarly","VgRasterLate")]:
        n=k if isinstance(k,str) else "Early+Late raster"; A=[m("a",v,k) for v in V]
        print(f"\n{l} {n}: a = {st.mean(A):.3f} ("+" ".join(f"{x:.3f}" for x in A)+")")
        for s in S[1:]:
            d=[m(s,v,k)-a for v,a in zip(V,A)]; print(f"  {s} {st.mean(d):+.3f} | "+" ".join(f"{x:+.3f}" for x in d))
    print(f"\n{l} counters (jobs tested emitted triangles worked idle longest), mean of views; largest change of a view against a, %")
    C=[("jobs",),("clusters_tested",),("clusters_emitted",),("selected_triangles",),("waves","worked"),("waves","idle"),("waves","longest")]
    def c(s,v,p):
        def g(j):
            x=j["vg"]
            for q in p: x=x[q]
            return x
        return st.median([g(j) for j in D[s,v]])
    for s in S: print(f"  {s} "+" ".join(f"{st.mean([c(s,v,p) for v in V]):.0f}" for p in C)+" | "+" ".join(f"{max(abs(c(s,v,p)/c('a',v,p)-1)*100 for v in V):.2f}" for p in C[:4])+" | longest "+" ".join(f"{c(s,v,C[6]):.0f}" for v in V))
