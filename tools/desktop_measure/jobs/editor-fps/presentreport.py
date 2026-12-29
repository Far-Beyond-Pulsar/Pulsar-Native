"""presentreport.py: A to D of present.sh: pace, waits, own work, GPU time, log lines."""
import json,os,re,statistics as st
T=['A1','B1','C1','D1','E1','F1','G1','D2','C2','B2','A2']; T=[t for t in T if os.path.exists(f'present/{t}/moving/flight.json')]
W=('wgpui: acquire swapchain','render scheduler: idle wait','render scheduler: renderer locked elsewhere','RenderGraph: wait for encoder-finish threads')
for leg in ('still','moving'):
    print('##',leg); print('| run | fps | median | p95 | worst | over 25 ms | cpu | gpu |')
    for t in T:
        F=json.load(open(f'present/{t}/{leg}/flight.json'))['frames']; I=sorted(f['interval_ms'] for f in F); m=lambda k: st.median(f[k] for f in F if f[k])
        print(f'| {t} | {1000/st.mean(I):.1f} | {st.median(I):.1f} | {I[int(len(I)*.95)]:.1f} | {I[-1]:.1f} | {100*sum(x>25 for x in I)/len(I):.0f} % | {m("cpu_ms"):.2f} | {m("gpu_ms"):.2f} | {len(F)}')
    for t in T:
        p=f'raw/cpu-present-{t}-{leg}.json'
        if not os.path.exists(p): continue
        d=json.load(open(p)); 
        if 'frames' not in d.get('frame_times',{}): print(t,'recording unreadable',str(d['frame_times'])[:200]); continue
        n=d['frame_times']['frames']; per=d['frame_times']['frame_period_ms']
        print(t,'recorded',n,'frames, period p50',per['p50'],'p95',per['p95'],'helio_frame p50',d['frame_times']['frame_cost_ms']['p50'])
        for w in W:
            r=[(s['thread'],round(s['total_ms']/n,2),s['calls'],s['per_call_ms']['p95'],s['per_call_ms']['max']) for s in d['top']['scopes'] if s['name']==w]; print('    ',w,r or 'none')
        q=[(x if isinstance(x,list) else list(x.values())) for x in d.get('presents',{}).get('rows',[])]
        if q:
            sec=(q[-1][1]-q[0][1])/1e9; P=sorted(x[1] for x in q if 'queue.present' in x[0]); E=sorted(x[1]+x[2] for x in q if x[0]=='helio_frame'); G=sorted(x[1] for x in q if x[0]=='wgpui: renderer draw'); new=0; seen=0
            for g in G:
                c=sum(e<=g for e in E); new+=c>seen; seen=max(seen,c)
            print('     presents per second',round(len(P)/sec,1),' window draws',round(len(G)/sec,1),' of them after a newly finished viewport frame',round(new/sec,1),' viewport frames',round(len(E)/sec,1),' rows',len(q))
        else: print('     no present rows',str(d.get('presents'))[:200])
        w=sum(s['total_ms'] for s in d['top']['scopes'] if s['thread']=='Helio Runtimes' and s['name'] in W[1:]); own=[s['self_ms'] for s in d['top']['scopes'] if s['thread']=='Helio Runtimes' and s['name'] not in W[1:]]; print('     render thread own work per frame',round(sum(own)/n,2),' submit',[round(s['total_ms']/n,2) for s in d['top']['scopes'] if s['name']=='RenderGraph: queue.submit (graph)'])
        print('     compositor/present scopes',[(s['thread'],s['name'],round(s['total_ms']/n,2)) for s in d['top']['scopes'] if re.search('ompositor|present',s['name']+s['thread']) and s['total_ms']/n>.2][:8]); print('     threads busy',[(y['thread'],round(y['busy_ms']/n,2)) for y in d['threads']['threads']][:6])
for t in T:
    x=open(f'present/logs/{t}.log',encoding='utf-8',errors='replace').read(); print('--',t,[l[:260] for l in x.splitlines() if re.search('SWITCHES|DRAWING|PICTURE|window|Traceback|Error',l)])
    m=re.findall(r'log folder (.+)',x)
    if m:
        L=open(os.path.join(m[-1].strip(),'engine.log'),encoding='utf-8',errors='replace').read().splitlines(); b=[l[:260] for l in L if re.search(r'swapchain|Failed to acquire|surface|device.{0,12}lost|panicked|alidation|UI compositor|resent mode|DXGI|0x887A',l,re.I)]; print('   log',m[-1].strip(),len(b),b[:10])

X=next((z for z in ('A1','A2') if os.path.exists(f'present/{z}/def/flight.json')),None)
if X:
    import segs
    print('## extra: still camera, base5 as in A'); L=open('present/logs/'+X+'.log',encoding='utf-8',errors='replace').read()
    for t in ('still','w4','b400','b40','def'):
        F=json.load(open(f'present/{X}/{t}/flight.json'))['frames']; I=sorted(f['interval_ms'] for f in F); m=lambda k: st.median(f[k] for f in F if f[k]); d=json.load(open(f'raw/cpu-present-{X}-{t}.json')); n=d['frame_times']['frames']; g=lambda a: round(sum(s['total_ms'] for s in d['top']['scopes'] if s['name']==a and s['thread']=='Helio Runtimes')/n,3)
        print(t,f"fps {1000/st.mean(I):.1f} median {st.median(I):.1f} p95 {I[int(len(I)*.95)]:.1f} cpu {m('cpu_ms'):.2f} gpu {m('gpu_ms'):.2f} | recorded: finish wait",g('RenderGraph: wait for encoder-finish threads'),'last piece',g('RenderGraph: graphics encoder.finish (last segment)'),'record',g('RenderGraph: record passes'),'submit',g('RenderGraph: queue.submit (graph)'),'frame mean',d['frame_times']['frame_cost_ms']['mean'],'p50',d['frame_times']['frame_cost_ms']['p50'])
        r=re.search(rf'CPU present-{X}-{t} recording (\S+\.pprec)',L)
        if r: segs.go(r[1])

for t in T: print('DEVICE',t,[l.split('DEVICE ')[1][:200] for l in open(f'present/logs/{t}.log',encoding='utf-8',errors='replace') if 'DEVICE ' in l])
