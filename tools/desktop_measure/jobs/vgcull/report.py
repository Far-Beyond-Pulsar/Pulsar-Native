"""report.py: the museum's moving views, N (main) against V (Meshes 249): median over frames of each run, the runs' mean, for the culls, the whole frame and every pass that moves by 0.03 ms. "MeshShadow: clusters" is the shadow cull and the drawing after it."""
import re,ast,glob,os,statistics as st
O='D:/pulsar-builds/results/vgcull/'
for a in ('dx12','vulkan'):
    D={}
    for p in sorted(glob.glob(O+f'museum-{a}-[1-4]-?/log.txt')):
        _,_,i,k=os.path.basename(os.path.dirname(p)).split('-')
        for x in open(p,encoding='utf-8',errors='replace'):
            m=re.match(r'FRAME (\S+) (\d+) (\d+) (\S+) (\[.*\])\s*$',x)
            if not m or int(m[2])<3: continue
            g={}
            for n,v in ast.literal_eval(m[5]): g[n]=g.get(n,0)+v
            t=re.search(r'[\d.]+',m[4]); g['TOTAL']=float(t[0]) if t else 0; D.setdefault(m[1].split('~')[0],{}).setdefault(k,{}).setdefault(i,[]).append(g)
    for v,d in D.items():
        if len(d)<2: print(a,v,'only',list(d)); continue
        print(f'## {a} {v}',{k:[len(x) for x in r.values()] for k,r in d.items()}); R=[]
        for n in {n for r in d.values() for G in r.values() for g in G for n in g}:
            q={k:[st.median(g.get(n,0) for g in G) for G in d[k].values()] for k in 'NV'}; z={k:sum(x)/len(x) for k,x in q.items()}; c=z['V']-z['N']
            if n in ('TOTAL','VgCullEarly','VgCullLate','MeshShadow: clusters') or abs(c)>=.03: R.append((n!='TOTAL','Cull' not in n and 'clusters' not in n,-abs(c),f"{n:44} N {z['N']:.3f} V {z['V']:.3f} {c:+.3f} ({c/z['N']*100 if z['N'] else 0:+.0f}%)  N {[round(x,3) for x in q['N']]} V {[round(x,3) for x in q['V']]}"))
        for r in sorted(R): print(r[3])
