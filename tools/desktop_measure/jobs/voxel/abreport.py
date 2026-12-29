# abreport.py <results/voxel/ab>: every flight's table in one line each, coarse share and worst error summed over the seconds, and the editor's own scopes
import csv,glob,os,sys,json,re
R=sys.argv[1]; pct=lambda v,p: sorted(v)[min(len(v)-1,int(p*len(v)))]
cols="update_cpu_ms results_ms plan_ms evict_ms generate_ms drawn_ms table_ms record_ms wait_ms pass_prepare_ms pass_execute_ms worker_ms".split()
for x in ("cross","stand","fall","land"):
    print("==",x)
    for d in sorted(glob.glob(f"{R}/flight-{x}-*")):
        f=[p for p in glob.glob(d+"/stress_*.csv")][0]; r=list(csv.DictReader(open(f))); t=[float(q["t"]) for q in r]; iv=[float(q["interval_ms"]) for q in r]
        cap=[q["captured"]!="0" for q in r]; keep=[i for i in range(1,len(r)) if not cap[i] and not cap[i-1]]
        c=sum(float(r[i]["coarse"])*iv[i]/1000 for i in range(len(r)))
        e=sum(max(0,float(r[i]["worst_px"])-1)*iv[i]/1000 for i in range(len(r)))
        s2=sum(iv[i]/1000 for i in range(len(r)) if float(r[i]["worst_px"])>2)
        k=[iv[i] for i in keep]
        print(f"{os.path.basename(d)[7:]:16} frames {len(r)} capt {sum(cap)} | frame mean {sum(k)/len(k):.2f} p99 {pct(k,.99):.1f} max {max(k):.1f} | coarse max {max(float(q['coarse']) for q in r):.4f} sum {c*1000:.2f} ms-share | worst max {max(float(q['worst_px']) for q in r):.2f} excess {e:.2f} px s, over 2 px {s2:.2f} s")
        print("   ", " ".join(f"{n[:-3]} {sum(float(r[i][n]) for i in keep)/len(keep):.3f}/{max(float(r[i][n]) for i in keep):.1f}" for n in cols))
        g=[l for l in open(d+"/log.txt",errors="replace") if re.search(r"renderer gpu mean|chunk gpu mean|renderer cpu mean|sun occlusion|cpu \(recording\)|loaded in",l)]
        for l in g: print("      ",l.strip()[13:420])
