"""pairreport.py <plain|curtains|planet> [rate6]: base5 against wgpu5, or wgpu5 against rate6, in one scene: frame times without the profiler, the recordings, the pictures' differences, and what the editors' logs say."""
import json,sys,glob,os,re,statistics as st
from PIL import Image,ImageChops,ImageStat
sc=sys.argv[1]; X=('free7-1','free7count-1','free7count-2','free7-2') if sys.argv[2:]==['count'] else ('free7v-1','free7countv-1','free7countv-2','free7v-2') if sys.argv[2:]==['countvk'] else ('free7b-1','free8-1','free8-2','free7b-2') if sys.argv[2:]==['read'] else ('free7v-1','free8v-1','free8v-2','free7v-2') if sys.argv[2:]==['readvk'] else ('main6f-1','free7f-1','free7f-2','main6f-2') if sys.argv[2:]==['main'] else ('main6fv-1','free7fv-1','free7fv-2','main6fv-2') if sys.argv[2:]==['mainvk'] else ('wgpu5-3','rate6-1','rate6-2','wgpu5-4') if sys.argv[2:]==['rate6'] else ('main6-1','rate6-1','rate6-2','main6-2') if sys.argv[2:]==['main6'] else ('mainv-1','ratev-1','ratev-2','mainv-2') if sys.argv[2:]==['vulkan'] else ('base5-1','wgpu5-1','wgpu5-2','base5-2'); N=lambda r: r.rsplit('-',1)[0]; A,B_=N(X[0]),N(X[1]); T={}
R=[r for r in X if os.path.exists(f'pair/{sc}-{r}/moving/flight.json')]
rows={}; LAST={leg:min([json.load(open(f'pair/{sc}-{r}/{leg}/flight.json'))['frames'][-1]['seconds'] for r in R] or [0]) for leg in ('still','moving')}; print('frames counted up to second',LAST)  # the same stretch of the path in every run
def put(k,r,v): rows.setdefault(k,{})[r]=v
for r in R:
    for leg in ('still','moving'):
        d=json.load(open(f'pair/{sc}-{r}/{leg}/flight.json')); F=[f for f in d['frames'] if f['seconds']<=LAST[leg]]; I=sorted(f['interval_ms'] for f in F); n=d['gpu_passes']
        top=[i for i,x in enumerate(n) if ':' not in x and not x.startswith('__')]
        put(f'{leg}: frame interval, median',r,st.median(I)); put(f'{leg}: frame interval, 95th percentile',r,I[int(len(I)*.95)]); put(f'{leg}: frames per second',r,1000/st.mean(I))
        put(f'{leg}: CPU, median',r,st.median(f['cpu_ms'] for f in F if f['cpu_ms'])); put(f'{leg}: CPU render, median',r,st.median(f['cpu_phases'][-1] or 0 for f in F))
        G=[f for f in F if f['gpu_ms']]; put(f'{leg}: whole GPU frame, median',r,st.median(f['gpu_ms'] for f in G)); put(f'{leg}: all passes together, median',r,st.median(sum(f['gpu_passes'][i] or 0 for i in top) for f in G)); put(f'{leg}: GPU time in no pass, median',r,st.median(f['gpu_ms']-sum(f['gpu_passes'][i] or 0 for i in top) for f in G))
        if leg=='still': print(r,d['resolution'],d['start'],'frames',len(F))
    for leg in ('still','moving'):
        p=f'raw/cpu-{sc}-{r}-{leg}.json'
        if not os.path.exists(p): print('no recording',p); continue
        d=json.load(open(p)); 
        if 'frames' not in d.get('frame_times',{}): print('recording',p,'unreadable',str(d['frame_times'])[:200]); continue
        n=d['frame_times']['frames']; x={s['name']:s for s in d['top_render']['scopes']}; g=lambda k,f='per_frame_self_ms': x.get(k,{}).get(f,0)
        fin=[y for y in d['threads']['threads'] if y['thread'].startswith('helio-encoder')]
        put(f'rec {leg}: helio_frame, median',r,d['frame_times']['frame_cost_ms']['p50']); put(f'rec {leg}: helio_frame without the wait for finish threads',r,d['frame_times']['frame_cost_ms']['p50']-g('RenderGraph: wait for encoder-finish threads')); put(f'rec {leg}: finish threads together',r,sum(y['busy_ms'] for y in fin)/n); put(f'rec {leg}: finish segments per frame',r,sum(s['calls'] for s in d['top']['scopes'] if s['name']=='RenderGraph: encoder.finish (segment)')/n)
        put(f'rec {leg}: wait for finish threads',r,g('RenderGraph: wait for encoder-finish threads')); put(f'rec {leg}: queue.submit',r,g('RenderGraph: queue.submit (graph)')); put(f'rec {leg}: record passes, whole',r,g('RenderGraph: record passes','per_frame_total_ms')); put(f'rec {leg}: last segment finish',r,g('RenderGraph: graphics encoder.finish (last segment)'))
print('| ms |',' | '.join(R),f'| {A} | {B_} | change |')
for k,v in rows.items():
    b=[v[r] for r in R if N(r)==A and r in v]; w=[v[r] for r in R if N(r)==B_ and r in v]; B=st.mean(b) if b else float('nan'); W=st.mean(w) if w else float('nan')
    print('|',k,'|',' | '.join(f'{v[r]:.2f}' if r in v else '-' for r in R),f'| {B:.2f} | {W:.2f} | {W-B:+.2f} |')
P={r:sorted(glob.glob(f'pair/{sc}-{r}/picture/**/*.png',recursive=True)) for r in R}; print({r:[os.path.basename(x) for x in v] for r,v in P.items()})
for r in R:
    if not P[r]: P[r]=[x for x in [f'shots/check-{sc}-{r}.png'] if os.path.exists(x)]
def diff(a,b):
    x,y=Image.open(a).convert('RGB'),Image.open(b).convert('RGB')
    if x.size!=y.size: return f'sizes {x.size} {y.size}'
    d=ImageChops.difference(x,y); g=d.convert('RGB').split(); m=ImageChops.lighter(ImageChops.lighter(g[0],g[1]),g[2]); h=m.histogram(); N=sum(h)
    return f'mean {st.mean(ImageStat.Stat(d).mean):.3f} largest {max(e[1] for e in d.getextrema())} of 255; pixels off by more than 8: {100*sum(h[9:])/N:.3f} %, more than 32: {100*sum(h[33:])/N:.4f} %'
def pair(a,b,i=-1,j=-1):
    if P.get(a) and P.get(b): print(f'picture {a}[{i}] against {b}[{j}]:',diff(P[a][i],P[b][j]))
a1,b1,b2,a2=X; pair(a1,a1,0,-1); pair(a1,a2); pair(b1,b2); pair(a1,b1); pair(a2,b2); pair(a1,b2); pair(a2,b1)
P={r:sorted(glob.glob(f'pair/{sc}-{r}/movepic/**/*.png',recursive=True)) for r in R}
if any(P.values()): print('-- moving pictures'); [pair(u,v,i,i) for i in range(3) for u,v in ((a1,a2),(b1,b2),(a1,b1),(a2,b2))]
for leg in ('still','moving'):
    for r in R:
        d=json.load(open(f'pair/{sc}-{r}/{leg}/flight.json')); n=d['gpu_passes']; F=[f for f in d['frames'] if f['gpu_ms']]
        for i,x in enumerate(n):
            if not x.startswith('__'): T.setdefault((leg,x),{})[r]=st.median(f['gpu_passes'][i] or 0 for f in F)
    print(f'-- GPU passes, {leg}: |',' | '.join(R),f'| {A} | {B_} | change |')
    for (l,x),v in sorted(((k,v) for k,v in T.items() if k[0]==leg),key=lambda z:-max(z[1].values())):
        if max(v.values())<.05: continue
        m=lambda t: st.mean([v.get(r,0) for r in R if N(r)==t] or [0]); print('|',x,'|',' | '.join(f'{v.get(r,0):.2f}' for r in R),f'| {m(A):.2f} | {m(B_):.2f} | {m(B_)-m(A):+.2f} |')
bad=re.compile(r'validation|device.{0,12}lost|DXGI_ERROR|D3D12|0x887A|Device.{0,10}removed|panick|uncaptured|command list|resource state|barrier',re.I)
for r in R:
    L={'base5-1':'base5-2'}.get(r,'s-'+r) if sc=='plain' and A=='base5' else r; t=open(f'pair/logs/{sc}-{L}.log',encoding='utf-8',errors='replace').read(); m=re.findall(r'log folder (.+)',t)
    print('   DEVICE',r,[l.split('DEVICE ')[1][:200] for l in t.splitlines() if 'DEVICE ' in l])
    print(f'-- {r}:',[l[:330] for l in t.splitlines() if 'GPU USE' in l or '[quiet]' in l],'Traceback' if 'Traceback' in t else '')
    if not m: print('   NO LOG FOLDER'); continue
    seen={}; levels={}
    for l in open(os.path.join(m[-1].strip(),'engine.log'),encoding='utf-8',errors='replace'):
        q=re.search(r'\b(ERROR|WARN)\b',l)
        if q: levels[q[1]]=levels.get(q[1],0)+1
        if bad.search(l) or (q and q[1]=='ERROR'): k=re.sub(r'[\d.]+','#',l)[:200]; seen.setdefault(k,[0,l.strip()[:300]])[0]+=1
    print('   log',m[-1].strip(),levels); [print('     ',c,'x',l) for c,l in sorted(seen.values(),key=lambda x:-x[0])[:14]]
