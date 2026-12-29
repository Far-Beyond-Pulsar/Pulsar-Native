"""passpairs.py <new letter> <scene-api> <word|word...> [least]: phase_pace's GPU pass times in turns main, new, new, main: frame, every pass whose name has one of the words, and any other pass that moved by over 0.05 ms in both pairs"""
import json,os,sys,statistics as st
M=os.environ.get('BASE','M'); k,x,w=sys.argv[1:4]; w=w.lower().split('|'); least=float(sys.argv[4]) if len(sys.argv)>4 else .02
D=[json.load(open(f'raw/pace-{b}-{x}-front-{n}.json')) for b,n in ((M,1),(k,1),(k,2),(M,2))]
for l in ('still','moving'):
    R=[d[l] for d in D]; print(f'== {x} {l}, {M} {k} {k} {M}'); f=lambda g:[g(r) for r in R]
    def row(n,v): print(f'{n:44}',' '.join(f'{a:7.3f}' for a in v),f'| {(v[0]+v[3])/2:.3f} -> {(v[1]+v[2])/2:.3f}  {(v[1]+v[2]-v[0]-v[3])/2:+.3f}')
    row('fps',f(lambda r:st.median(r['fps']))); row('GPU frame',f(lambda r:st.median(r['gpu_ms']))); P=sorted(set().union(*[r['passes'] for r in R])); s=[0]*4
    for p in P:
        v=[r['passes'].get(p,0) or 0 for r in R]
        if any(a in p.lower() for a in w):
            if max(v)>=least: row(p,v)
            if ':' not in p and not p.startswith('__'): s=[a+b for a,b in zip(s,v)]
        elif min(abs(v[1]-v[0]),abs(v[2]-v[3]))>.05: row('* '+p,v)
    row('sum of the named passes',s)
