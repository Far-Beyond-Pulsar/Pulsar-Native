"""timesreport.py: whole frame and the lighting passes of times.sh, each run and the means"""
import re,sys,os
T='D:/pulsar-builds/results/dots/times-6803e49b2/'
def read(p):
    r={}
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.search(r'\[timings\] (.+?) ([\d.]+) ms \((\d+) frames\)',l)
        if m: r[m[1]]=r.get(m[1],0)+float(m[2])
    return r
for api in ('dx12','vulkan'):
    for w in ('bar','cathedral'):
        R={s:[read(f'{T}{api}/{w}-{s}-{i}.log') for i in (1,2,3)] for s in ('main','branch')}
        def row(n,f):
            a=[f(x) for x in R['main']]; b=[f(x) for x in R['branch']]; A,B=sum(a)/3,sum(b)/3
            print(f"{n:26} main {' '.join('%.3f'%x for x in a)} = {A:.3f} | branch {' '.join('%.3f'%x for x in b)} = {B:.3f} | {B-A:+.3f}")
        print('##',api,w); row('graph',lambda x:x.get('__graph_graphics',0)+x.get('__graph_compute',0))
        row('sum of passes',lambda x:sum(v for k,v in x.items() if not k.startswith('__')))
        row('all GI*',lambda x:sum(v for k,v in x.items() if k.startswith('GI'))); row('all Denoise*',lambda x:sum(v for k,v in x.items() if k.startswith('Denoise')))
        names=set().union(*[set(x) for s in R.values() for x in s])
        d=lambda k:sum(x.get(k,0) for x in R['branch'])/3-sum(x.get(k,0) for x in R['main'])/3
        for k in sorted(names,key=lambda k:-abs(d(k))):
            if k.startswith('__'): continue
            if abs(d(k))>.03 or k in('GIGather','DenoiseRadiance'): row('  '+k,lambda x:x.get(k,0))
        print('  only on one side:',[k for k in names if (k in R['main'][0])!=(k in R['branch'][0])])
