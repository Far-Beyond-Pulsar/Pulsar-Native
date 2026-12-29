"""timesreport.py: before (main 1cb53fdd) and after (with Helio 541, Plugin_GI 41, Plugin_Lights 94), runs in the order before after after before: the graph, the sum of the GI, denoiser and direct light passes, each of those, and every other pass that moves by over 0.02 ms in both pairs"""
import re
T='D:/pulsar-builds/results/bounced/times/'; W=('GI','Denoise','RadianceCache','LightDirect')
def read(p):
    r={}
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.search(r'\[timings\] (.+?) ([\d.]+) ms \((\d+) frames\)',l)
        if m: r[m[1]]=r.get(m[1],0)+float(m[2])
    return r
for a in ('dx12','vulkan'):
    for w in ('bar','cathedral'):
        R=[read(f'{T}{a}-{w}-{i}-{s}.log') for i,s in ((1,'before'),(2,'after'),(3,'after'),(4,'before'))]
        def row(n,f):
            v=[f(x) for x in R]; print(f"{n:36} "+' '.join(f'{x:7.3f}' for x in v)+f' | {(v[0]+v[3])/2:.3f} -> {(v[1]+v[2])/2:.3f}  {(v[1]+v[2]-v[0]-v[3])/2:+.3f}')
        print(f'## {a} {w}: before after after before'); row('graph',lambda x:x.get('__graph_graphics',0)+x.get('__graph_compute',0)); row('sum of all passes',lambda x:sum(v for k,v in x.items() if not k.startswith('__')))
        N=lambda k:any(q in k for q in W); row('sum of the named passes',lambda x:sum(v for k,v in x.items() if N(k)))
        for k in sorted(set().union(*R)):
            v=[x.get(k,0) for x in R]
            if k.startswith('__'): continue
            if N(k): row('  '+k,lambda x:x.get(k,0))
            elif min(abs(v[1]-v[0]),abs(v[2]-v[3]))>.02: row('* '+k,lambda x:x.get(k,0))
