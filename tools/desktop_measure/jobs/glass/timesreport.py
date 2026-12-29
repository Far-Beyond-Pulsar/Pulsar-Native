"""timesreport.py: main (1822d0cc0) against 2747 (abb8168eb): the graph and every pass that differs, runs A B B A"""
import re
T='D:/pulsar-builds/results/glass/times/'
def read(p):
    r={}
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.search(r'\[timings\] (.+?) ([\d.]+) ms \((\d+) frames\)',l)
        if m: r[m[1]]=r.get(m[1],0)+float(m[2])
    return r
for a in ('dx12','vulkan'):
    for w in ('bar','cathedral'):
        for k in ('standing','walking'):
            R={'main':[read(f'{T}{a}/{w}-{k}-{i}-glassmain.log') for i in (1,4)],'2747':[read(f'{T}{a}/{w}-{k}-{i}-glass.log') for i in (2,3)]}
            v=lambda s,f:[f(x) for x in R[s]]; g=lambda x:x.get('__graph_graphics',0)+x.get('__graph_compute',0); q=lambda x:sum(z for n,z in x.items() if not n.startswith('__'))
            print(f'## {a} {w} {k}')
            for n,f in (('graph',g),('sum of passes',q)):
                A,B=v('main',f),v('2747',f); print(f"{n:36} main {A[0]:.3f} {A[1]:.3f} | 2747 {B[0]:.3f} {B[1]:.3f} | {sum(B)/2-sum(A)/2:+.3f}")
            N=set().union(*[set(x) for s in R.values() for x in s]); L=[]
            for n in N:
                if n.startswith('__'): continue
                A,B=v('main',lambda x:x.get(n,0)),v('2747',lambda x:x.get(n,0)); L.append((sum(B)/2-sum(A)/2,n,A,B))
            for d,n,A,B in sorted(L,key=lambda z:-abs(z[0])):
                if abs(d)>.02: print(f"  {n:34} main {A[0]:.3f} {A[1]:.3f} | 2747 {B[0]:.3f} {B[1]:.3f} | {d:+.3f}")
