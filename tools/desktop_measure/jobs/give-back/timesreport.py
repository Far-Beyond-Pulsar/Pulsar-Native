"""timesreport.py: old (Plugin_GI f8b21c9), before (40, 9bba81f) and after (41, 06da105), runs in the order old before after after before old: the graph, every pass that moves by over 0.02 ms in either step, and the gather"""
import re
T='D:/pulsar-builds/results/give-back/times/'; S=(('old',1,6),('before',2,5),('after',3,4))
def read(p):
    r={}
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.search(r'\[timings\] (.+?) ([\d.]+) ms \((\d+) frames\)',l)
        if m: r[m[1]]=r.get(m[1],0)+float(m[2])
    return r
for a in ('dx12','vulkan'):
    for w in ('bar','cathedral'):
        R={s:[read(f'{T}{a}-{w}-{i}-{s}.log') for i in k] for s,*k in S}
        def row(n,f):
            v={s:[f(x) for x in R[s]] for s in R}; m={s:sum(x)/2 for s,x in v.items()}; d=(m['before']-m['old'],m['after']-m['before'])
            return d,f"{n:34} "+' | '.join(f"{s} {x[0]:.3f} {x[1]:.3f}" for s,x in v.items())+f" | 40: {d[0]:+.3f}, 41: {d[1]:+.3f}"
        print(f'## {a} {w}')
        for n,f in (('graph',lambda x:x.get('__graph_graphics',0)+x.get('__graph_compute',0)),('sum of passes',lambda x:sum(v for k,v in x.items() if not k.startswith('__'))),('all GI*',lambda x:sum(v for k,v in x.items() if k.startswith('GI')))): print(row(n,f)[1])
        L=[(k,)+row('  '+k,lambda x:x.get(k,0)) for k in set().union(*[x for v in R.values() for x in v]) if not k.startswith('__')]
        for k,d,t in sorted(L,key=lambda z:-max(map(abs,z[1]))):
            if max(map(abs,d))>.02 or k=='GIGather': print(t)
