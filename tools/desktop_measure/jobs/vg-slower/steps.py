# steps.py <rounds> <a> <b>: b minus a per view (median of 3 captures, then mean of the rounds given), and VgCullEarly of each capture pass
import json,sys,statistics as st
R="D:/pulsar-builds/jobs/vg-slower/runs"; V="hero-lucy hero-thai hero-green-dragon-closeup hero-canopy hero-courtyard crowd-forest normal-overview".split()
L=sys.argv[1].split(","); a,b=sys.argv[2:4]
if len(sys.argv)>4: V=sys.argv[4].split(",")
def caps(l,x,v,k): return [json.load(open(f"{R}/{l}-{x}/{v}{s}.json"))["gpu_ms"].get(k,0) for s in("","~2","~3")]
print(f"{a} -> {b}, rounds {L}; mean | "+" | ".join(V))
for k in "TOTAL VgCullEarly VgCullLate VgRasterEarly VgRasterLate VgHizLate HiZBuild VgShade VgBvh LightSample".split():
    for l in L:
        A=[st.median(caps(l,a,v,k)) for v in V]; B=[st.median(caps(l,b,v,k)) for v in V]; d=[y-x for x,y in zip(A,B)]
        print(f"{k:14}{l}: {st.mean(A):.3f} -> {st.mean(B):.3f}  {st.mean(d):+.3f} | "+" | ".join(f"{x:+.3f}" for x in d))
for l in L:
    for x in (a,b): print(f"VgCullEarly {l} {x}, captures 1/2/3: "+" | ".join("/".join(f"{c:.3f}" for c in caps(l,x,v,"VgCullEarly")) for v in V))
