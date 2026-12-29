"""bar.py: the bar, views 23 and 250, two runs a side: share of the path tracer's light by part, unevenness, and how far runs differ from each other. Standard library only."""
import struct,array,math,itertools
J='D:/pulsar-builds/jobs/dots/refs/bar/results/blender165/bar-reference/'; O='D:/pulsar-builds/results/guide/bar/'
B={'wall above the paintings':(265,146,425,166),'wall below the paintings':(265,238,640,262),'wall right of the paintings':(560,150,600,262),'pillar':(608,120,650,262),'whole':(0,0,720,405)}
def load(p):
    d=open(p,'rb').read(); w,h=struct.unpack('<II',d[:8]); a=array.array('f'); a.frombytes(d[8:]); return w,h,a
def px(o): w,h,a=o; return [[(lambda i:(.2126*a[i]+.7152*a[i+1]+.0722*a[i+2])/a[i+3] if a[i+3] else 0)(4*(y*w+x)) for x in range(w)] for y in range(h)]
def blocks(p,b): return [[sum(sum(p[yy][x:x+8]) for yy in range(y,y+8))/64 for x in range(b[0],b[2]-7,8)] for y in range(b[1],b[3]-7,8)]
flat=lambda m:[v for r in m for v in r]
def diff(a,b): a,b=flat(a),flat(b); return 100*sum(abs(p-q) for p,q in zip(a,b))/(sum(a)/2+sum(b)/2)
import os,sys
N=[n for n in ('before-1','before-2','before-3','before-4','after-1','after-2','fix-1','fix-2') if os.path.exists(f'{O}{n}/small-view250_realtime.f32') and os.path.exists(f'{O}{n}/small-view23_realtime.f32')]
S={s:[n for n in N if n.startswith(s)] for s in ('before','after','fix')}
rng=lambda D,p:(lambda c:f'{min(c):.2f} to {max(c):.2f}' if c else '-')([D[q] if q in D else D[q[::-1]] for q in p])
for v,ref in ((250,'sums-view62_reference.f32'),(23,'sums-view63_diffuse.f32')):
    R=px(load(J+ref)); P={n:px(load(f'{O}{n}/small-view{v}_realtime.f32')) for n in N}; print(f'## view {v}, against the path tracer\'s {ref}')
    for k,b in B.items():
        r=blocks(R,b); g={n:blocks(P[n],b) for n in N}; m=sum(flat(r)); D={(x,y):diff(g[x],g[y]) for x,y in itertools.combinations(N,2)}
        print(f'  {k:28} share of the light: '+' '.join(f'{n} {sum(flat(g[n]))/m:.3f}' for n in N)); print(f'  {"":28} error against it, %: '+' '.join(f'{n} {diff(g[n],r):.1f}' for n in N))
        print(f'  {"":28} runs apart, %: '+', '.join(f'{x} {rng(D,list(itertools.combinations(S[x],2)))}' for x in S)+' | before to after '+rng(D,list(itertools.product(S['before'],S['after'])))+', before to fix '+rng(D,list(itertools.product(S['before'],S['fix']))))
