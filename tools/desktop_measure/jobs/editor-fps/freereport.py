"""freereport.py <run>...: pace from the flights; from each recording: render thread, UI thread, compositor thread, presents, what waits on what, the GPU."""
import sys,json,re,os,bisect,collections,statistics as st
from concurrent.futures import ProcessPoolExecutor as Pool
ms=1e6
def union(v):
    o=[]
    for a,b in sorted(v):
        if o and a<=o[-1][1]: o[-1][1]=max(o[-1][1],b)
        else: o.append([a,b])
    return o
def over(U,a,b):
    i=max(0,bisect.bisect_right(U,[a,1<<63])-1); t=0
    while i<len(U) and U[i][0]<b: t+=max(0,min(b,U[i][1])-max(a,U[i][0])); i+=1
    return t
q=lambda v,p: sorted(v)[min(len(v)-1,int(len(v)*p))] if v else 0
def rec(a):
    t,leg=a; L=open(f'present/logs/{t}.log',encoding='utf-8',errors='replace').read(); m=re.findall(rf'present-{re.escape(t)}-{leg} recording (\S+\.pprec)',L)
    if not m: return t,leg,None
    import pprec; R=pprec.load(m[-1])[1]; N=collections.defaultdict(list); T=collections.defaultdict(list)
    for r in R:
        s=(r[2],r[2]+r[3]); N[(r[6],r[5])].append(s)
        T[r[6]].append((r[2],r[2]+r[3],r[5],r[1]))
    for v in N.values(): v.sort()
    H='Helio Runtimes'; hf=N[(H,'helio_frame')]; z,e=hf[0][0],hf[-1][1]; sec=(e-z)/1e9; n=len(hf); f=lambda th,x: [s for s in N.get((th,x),[]) if z<=s[0]<=e]; find=lambda x: next(((k[0],f(k[0],x)) for k in list(N) if k[1]==x and N[k]),('none',[]))
    tot=lambda v: sum(b-a for a,b in v)/ms
    G=union([(a,b) for a,b,_,_ in T['GPU']]); o={}
    ct,acq=find('wgpui: acquire swapchain'); pt,pres=find('wgpui: queue.present (draw)'); dt,draw=find('wgpui: renderer draw'); np_=max(1,len(pres))
    o['frames per second, recorded']=n/sec; o['helio_frame, median']=st.median((b-a)/ms for a,b in hf); idle=f(H,'render scheduler: idle wait'); o['render thread idle per frame']=tot(idle)/n
    top=[x for x in T[H] if x[2]!='render scheduler: idle wait' and z<=x[0]<=e]; d=min(x[3] for x in top); wait=f(H,'RenderGraph: wait for encoder-finish threads'); locked=f(H,'render scheduler: renderer locked elsewhere')
    busy=union([(x[0],x[1]) for x in top if x[3]==d and x[2]!='render scheduler: renderer locked elsewhere']); inside=sum(over(busy,a,b) for a,b in idle)/ms; o['render thread own work per frame']=(sum(b-a for a,b in busy)/ms-inside-tot(wait)-tot(locked))/n; o['finish wait per frame']=tot(wait)/n; o['renderer locked elsewhere per frame']=tot(locked)/n
    sub=f(H,'RenderGraph: queue.submit (graph)'); o['queue.submit per frame']=tot(sub)/max(1,len(sub)); o['queue.submit, longest']=max([(b-a)/ms for a,b in sub] or [0])
    P=union(pres); hit=[(b-a)/ms for a,b in sub if over(P,a,b)>0]; free=[(b-a)/ms for a,b in sub if over(P,a,b)==0]
    o['submits that met a present, %']=100*len(hit)/max(1,len(sub)); o['- those submits, median']=st.median(hit) if hit else 0; o['- those submits, longest']=max(hit or [0]); o['- other submits, median']=st.median(free) if free else 0; o['submit time beside a present per frame']=sum(over(P,a,b) for a,b in sub)/ms/n
    fin=[s for k,v in N.items() if 'encoder.finish' in k[1] and k[0]!='GPU' for s in v if z<=s[0]<=e]; hit=[(b-a)/ms for a,b in fin if over(P,a,b)>0]; free=[(b-a)/ms for a,b in fin if over(P,a,b)==0]; o['finish pieces that met a present, %']=100*len(hit)/max(1,len(fin)); o['- those pieces, median']=st.median(hit) if hit else 0; o['- other pieces, median']=st.median(free) if free else 0
    ui='Main Thread'; x=[y for y in T[ui] if z<=y[0]<=e and 'event loop idle' not in y[2]]
    if x:
        u=union([(y[0],y[1]) for y in x]); a=f(ui,'wgpui: acquire swapchain'); o['UI thread busy, ms per second']=sum(b-c for c,b in u)/ms/sec; o['- of it waiting for an image']=tot(a)/sec; dm=min(y[3] for y in x); w=max((y for y in x if y[3]==dm),key=lambda y:y[1]-y[0]); o['UI thread, longest stretch']=max((b-c)/ms for c,b in u); o['_longest UI scope']=w[2]+f' {(w[1]-w[0])/ms:.1f} ms'
        fr=[y for y in x if y[3]==dm]; o['UI thread stretches per second']=len(u)/sec
    o['_acquire on']=ct; L=[(b-a)/ms for a,b in acq]; o['acquire per present']=sum(L)/np_; o['acquire p95']=q(L,.95); o['acquire, longest']=max(L or [0]); o['acquires over 20 ms, %']=100*sum(y>20 for y in L)/max(1,len(L)); o['acquires of 40 ms or more, %']=100*sum(y>=40 for y in L)/max(1,len(L)); o['acquires of 40 ms or more, count']=sum(y>=40 for y in L); o['acquires, count']=len(L); o['UI scene draw per present']=tot(draw)/np_; o['present call per present']=tot(pres)/np_; o['present call, p95']=q([(b-a)/ms for a,b in pres],.95); o['present call, longest']=max([(b-a)/ms for a,b in pres] or [0]); us=find('wgpui: queue.submit (draw)')[1]; o['compositor queue.submit, longest']=max([(b-a)/ms for a,b in us] or [0])
    E=sorted(b for a,b in hf); new=seen=0; shown=[]
    for a,b in draw:
        c=bisect.bisect_right(E,a)
        if c>seen: new+=1; seen=c; shown.append(b)
    o['window presents per second']=len(pres)/sec; o['- with a new viewport frame']=new/sec; g=[(b-a)/ms for a,b in zip(shown,shown[1:])]; o['spacing of shown new frames, median']=st.median(g) if g else 0; o['- p95']=q(g,.95); o['- longest']=max(g or [0])
    lng=[s for s in acq if s[1]-s[0]>20*ms]; o['GPU busy, % of the time']=100*over(G,z,e)/(e-z); o['GPU busy during acquires over 20 ms, %']=100*sum(over(G,*s) for s in lng)/max(1,sum(b-a for a,b in lng)) if lng else float('nan')
    ps=[(b[0]-a[0])/ms for a,b in zip(hf,hf[1:])]; o['frame spacing, median']=st.median(ps); o['frame spacing, p95']=q(ps,.95); o['frame spacing, p99']=q(ps,.99); o['frame spacing, longest']=max(ps)
    o['_threads']=sorted({k for k in T if len(T[k])>50})[:14]; return t,leg,o
def main():
    T=[t for t in sys.argv[1:] if os.path.exists(f'present/{t}/moving/flight.json')]; print('runs',T,'missing',[t for t in sys.argv[1:] if t not in T])
    with Pool(8) as p: D={(t,l):o for t,l,o in p.map(rec,[(t,l) for t in T for l in ('still','moving')])}
    both=[t for t in T if re.search(r'-\d$',t)]; K=sorted({t.rsplit('-',1)[0] for t in both},reverse=True)
    for leg in ('still','moving'):
        W={}
        for t in T:
            J=json.load(open(f'present/{t}/{leg}/flight.json')); F=J['frames']; I=sorted(f['interval_ms'] for f in F); m=lambda k: st.median(f[k] for f in F if f[k]); W[t]={'viewport fps':1000/st.mean(I),'interval, median':st.median(I),'interval, p95':q(I,.95),'interval, worst':I[-1],'over 25 ms, %':100*sum(x>25 for x in I)/len(I),'CPU frame, median':m('cpu_ms'),'GPU frame, median':m('gpu_ms'),'frames':len(F)}; W[t].update({k:v for k,v in (D[(t,leg)] or {}).items()})
        print('##',leg,'|'.join(T),'| means',K); keys=list(dict.fromkeys(k for t in T for k in W[t]))
        for k in keys:
            v=[W[t].get(k) for t in T]
            if k[0]=='_': print(k,v); continue
            avg=[st.mean([W[t][k] for t in both if t.startswith(b+'-') and W[t].get(k) is not None] or [float('nan')]) for b in K]; print(f'| {k} | '+' | '.join('-' if x is None else f'{x:.2f}' for x in v)+' |'+(' || '+' | '.join(f'{x:.2f}' for x in avg)+' |' if both else ''))
    for t in T:
        L=open(f'present/logs/{t}.log',encoding='utf-8',errors='replace').read(); print('--',t,[l[:230] for l in L.splitlines() if re.search('SWITCHES|DEVICE|DRAWING|PICTURE|Traceback|Error|max_fps|compositor_thread',l)])
        m=re.findall(r'log folder (.+)',L)
        if m and os.path.exists(os.path.join(m[-1].strip(),'engine.log')):
            E=open(os.path.join(m[-1].strip(),'engine.log'),encoding='utf-8',errors='replace').read().splitlines(); b=[l[:300] for l in E if re.search(r'swapchain image|Failed to acquire|surface (lost|usable)|device.{0,12}lost|panick|alidation (e|E)|UI compositor: |resent mode|DXGI_ERR|0x887A',l,re.I)]; print('   log',m[-1].strip(),len(E),'lines; matches',len(b),b[:8])
if __name__=='__main__': main()
