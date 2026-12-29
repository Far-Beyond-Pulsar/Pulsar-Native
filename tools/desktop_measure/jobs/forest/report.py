"""report.py <log.txt>: a line a phase of one forest run: frame, what the rays held, the CPU time of the ray scene and the card's time of the acceleration structure builds."""
import sys,re,statistics as st
phase=None; D={}; order=[]
for l in open(sys.argv[1],encoding="utf-8",errors="replace"):
    m=re.search(r"BUILD (tlas|blas) (\d+) (\d+)",l)
    if m and phase: D[phase][m[1]].append((int(m[2])/1e6,int(m[3])))
    w=l.split()
    if l.startswith("PHASE "): phase=" ".join(w[1:3]); D[phase]=dict(tlas=[],blas=[],o={}); order.append(phase)
    if len(w)>3 and w[0] in("TOTAL","STATS","MICROS","CPUTOTAL"):
        k=" ".join(w[1:3])
        if k not in D: continue
        o=D[k]["o"]
        if w[0]=="TOTAL": o["t"]=" ".join(w[3:12]); phase=None if phase==k else phase
        if w[0]=="STATS": o["s"]=dict(x.split("=") for x in w[3:])
        if w[0]=="MICROS" and w[3].endswith("ray_scene_prepare_us"): o["m"]=" ".join(w[4:])
        if w[0]=="CPUTOTAL": o["c"]=w[3]
K="set_ray_instances set_ray_instances_limit ray_instances ray_standins ray_structures ray_instances_waiting ray_plant_groups ray_plants ray_plant_bytes set_instances_drawn set_meshes_waiting".split()
for p in order:
    d=D[p]; o=d["o"]; print(f"  {p}: {o.get('t')} | frame CPU {o.get('c')} ms | ray_scene_prepare_us {o.get('m')}"); s=o.get("s",{})
    print("    "+" ".join(f"{k}={s['meshes.'+k]}" for k in K if "meshes."+k in s))
    for n in("tlas","blas"):
        v=[a for a,_ in d[n]]
        print(f"    {n} builds on the card: {len(v)}"+(f", median {st.median(v):.3f} ms, most {max(v):.3f}, sum {sum(v):.1f} ms, instances or structures median {st.median([c for _,c in d[n]]):.0f}" if v else ""))
