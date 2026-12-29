"""report.py: the lighting rewrite's times. Part 1: A = Plugin_GI f8b21c9, B = 0391d9e, runs A B A B. Part 2: B = main, C = Helio 525, runs B C C B (screen-space reflections). Prints the graph, the sum of passes, the asked passes and every other that moves by over 0.02 ms in both pairs"""
import re,csv
T='D:/pulsar-builds/results/light-review/times/'; W=('GI','Denoise','RadianceCache','LightDirect','Tracer','Trace')
def read(p):
    r={}
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.search(r'\[timings\] (.+?) ([\d.]+) ms \((\d+) frames\)',l)
        if m: r[m[1]]=r.get(m[1],0)+float(m[2])
    return r
def table(R,a,b,all_=False):
    def row(n,f):
        v=[f(x) for x in R]; A=[v[i] for i in a]; B=[v[i] for i in b]; print(f"{n:38} "+' '.join(f'{x:7.3f}' for x in v)+f' | {sum(A)/2:.3f} -> {sum(B)/2:.3f}  {(sum(B)-sum(A))/2:+.3f}')
    row('graph',lambda x:x.get('__graph_graphics',0)+x.get('__graph_compute',0)); row('sum of all passes',lambda x:sum(v for k,v in x.items() if not k.startswith('__'))); N=lambda k:any(q in k for q in W)
    row('sum of the named passes',lambda x:sum(v for k,v in x.items() if N(k)))
    for k in sorted(set().union(*R)):
        v=[x.get(k,0) for x in R]
        if k.startswith('__') or max(v)<.005: continue
        if N(k): row('  '+k,lambda x:x.get(k,0))
        elif all_ and max(v)>.05 or min(abs(v[b[0]]-v[a[0]]),abs(v[b[1]]-v[a[1]]))>.02: row('* '+k,lambda x:x.get(k,0))
for a in ('dx12','vulkan'):
    for w in ('cathedral','lantern','walk'):
        print(f'## {a} {w}: A B A B'); table([read(f'{T}{a}-{w}-{i}-{s}.log') for i,s in ((1,'A'),(2,'B'),(3,'A'),(4,'B'))],(0,2),(1,3))
print('## dx12 screen-space reflections, fog_hall 1920x1080, main (B) and Helio 525 (C): B C C B')
R=[]
for t in ('1-B','2-C','3-C','4-B'):
    r={}
    for x in csv.DictReader(open(T+'ssr/'+t+'/passes.csv')): r[x['pass']]=r.get(x['pass'],0)+float(x['gpu_ms'])
    R.append(r)
table(R,(0,3),(1,2),True); [print(open(T+'ssr/'+t+'/frames.csv').read().strip()) for t in ('1-B','2-C','3-C','4-B')]
