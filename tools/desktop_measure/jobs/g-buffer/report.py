"""report.py: the smaller G-buffer's times, runs a b b a a b: graph and every pass that moves by over 0.02 ms and by more than either version's own spread"""
import re,glob,os,struct,sys
T=sys.argv[1] if len(sys.argv)>1 else 'D:/pulsar-builds/results/g-buffer/out/'
def read(p):
    r={}
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.search(r'\[timings\] (.+?) ([\d.]+) ms \((\d+) frames\)',l)
        if m: r[m[1]]=r.get(m[1],0)+float(m[2])
    return r
for s in ('bistro-1080','bistro-4k','bistro-4k-perf','cathedral-4k','city-4k','outdoor-1080'):
    if not os.path.exists(f'{T}{s}-1a.png'): continue
    R=[read(f'{T}{s}-{t}.txt') for t in ('1a','2b','3b','4a','5a','6b')]; w,h=struct.unpack('>II',open(f'{T}{s}-1a.png','rb').read(24)[16:]); print(f'## {s} (picture {w}x{h}): a b b a a b')
    def row(n,v): 
        a=[v[0],v[3],v[4]]; b=[v[1],v[2],v[5]]; print(f'{n:34}'+' '.join(f'{x:8.3f}' for x in v)+f' | a {sum(a)/3:.3f} b {sum(b)/3:.3f}  {(sum(b)-sum(a))/3:+.3f}  spread {max(a)-min(a):.3f} {max(b)-min(b):.3f}')
    row('graph',[x.get('__graph_graphics',0)+x.get('__graph_compute',0) for x in R]); row('sum of passes, no parts',[sum(v for k,v in x.items() if not k.startswith('__') and ':' not in k) for x in R])
    for k in sorted(set().union(*R),key=lambda k:-R[0].get(k,0)):
        v=[x.get(k,0) for x in R]; a=[v[0],v[3],v[4]]; b=[v[1],v[2],v[5]]
        if k.startswith('__'): continue
        if k in('GBuffer','DeferredLight') or abs(sum(b)-sum(a))/3>.02 and (min(b)>max(a) or max(b)<min(a)): row('  '+k,v)
