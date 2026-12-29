"""table.py [runs dir] [labels, e.g. r1,r2,r3 | c1,c2]: one table per view, medians (max-min) over every capture of each build, then each step."""
import json,glob,os,re,sys
from statistics import median
runs=sys.argv[1] if len(sys.argv)>1 else "D:/pulsar-builds/jobs/vg-slower/runs"
labels=sys.argv[2].split(",") if len(sys.argv)>2 else ["r1","r2","r3"]
VIEWS="hero-lucy hero-thai hero-green-dragon-closeup hero-canopy hero-courtyard crowd-forest normal-overview".split()
PASSES="TOTAL VgCullEarly VgCullLate VgRasterEarly VgRasterLate VgHizLate VgShade".split()
ORDER="main char0 char full full16 shad shad22 cells mainmaps shad22maps full@23 full@23g16".split()
data={}; passes=set()
for d in glob.glob(f"{runs}/*/"):
    m=re.match(r"([a-z]\d+)-(.+)$",os.path.basename(d.rstrip("/\\")))
    if not m or m[1] not in labels: continue
    for f in glob.glob(d+"/*.json"):
        n=os.path.basename(f)[:-5].split("~")[0]
        if n not in VIEWS: continue
        j=json.load(open(f)); v=j["vg"]; g=j["gpu_ms"]; passes|=set(g)
        row={p:g.get(p) for p in PASSES}
        c=v.get("culled") or {}
        row.update(tested=v["clusters_tested"],drawn=v["clusters_emitted"],jobs=v.get("jobs"),hw=v["tier_clusters"]["hw"],sw=v["tier_clusters"]["sw"],tris=v["selected_triangles"],
                   lost=(v.get("overflow") or {}).get("visible"),pages=(v.get("pool") or {}).get("resident_pages"))
        data.setdefault(n,{}).setdefault(m[2],[]).append(row)
def ms(xs):
    xs=[x for x in xs if x is not None]
    return "-" if not xs else f"{median(xs):.2f} ({max(xs)-min(xs):.2f})"
def cnt(xs):
    xs=[x for x in xs if x is not None]
    return "-" if not xs else (f"{median(xs)/1e6:.2f}M" if median(xs)>=1e6 else f"{median(xs)/1e3:.1f}k" if median(xs)>=1e4 else f"{median(xs):.0f}")
CN=["tested","drawn","jobs","hw","sw","tris","lost","pages"]
for v in VIEWS:
    if v not in data: continue
    b=[x for x in ORDER if x in data[v]]
    print(f"\n### {v}\n\n| build | n | "+" | ".join(PASSES+CN)+" |\n|"+"---|"*(2+len(PASSES)+len(CN)))
    for x in b:
        r=data[v][x]; print(f"| {x} | {len(r)} | "+" | ".join([ms([q[p] for q in r]) for p in PASSES]+[cnt([q[c] for q in r]) for c in CN])+" |")
STEPS=[("main","char0"),("char0","char"),("char","full"),("full","full16"),("full","shad"),("main","shad"),("main","char"),("main","full16"),("main","shad22"),("shad22","cells"),("main","cells"),("char","shad22"),("mainmaps","shad22maps"),("full@23","full@23g16")]
print("\n### Steps (difference of the medians in ms; * = larger than the wider of the two spreads)")
for a,b in STEPS:
    out=[]
    for v in VIEWS:
        d=data.get(v,{})
        if a not in d or b not in d: continue
        cell=[]
        for p in PASSES:
            A=[q[p] for q in d[a] if q[p] is not None]; B=[q[p] for q in d[b] if q[p] is not None]
            if not A or not B: continue
            x=median(B)-median(A); s=max(max(A)-min(A),max(B)-min(B)); 
            if p=="TOTAL" or abs(x)>max(s,0.02): cell.append(f"{p} {x:+.2f}{'*' if abs(x)>s else ''}")
        out.append(f"  {v}: "+", ".join(cell))
    if out: print(f"\n{a} -> {b}"); print("\n".join(out))
print("\npasses timed:",", ".join(sorted(passes)))
