import re
O='D:/pulsar-builds/results/crowd/'
def read(p):
    r={};k=None
    for l in open(p,encoding='utf-8',errors='replace'):
        m=re.match(r'(\d+) people by levels from the (street|roof) \((\d+) share a pose\): frame ([\d.]+) ms \(95% ([\d.]+)\), tick ([\d.]+), draw ([\d.]+), graphics card ([\d.]+) \(95% ([\d.]+)\)',l)
        if m: k=(int(m[1]),m[2]); r[k]=dict(zip(('frame','f95','tick','draw','gpu','g95'),map(float,m.groups()[3:]))); r[k]['pass']={}; continue
        m=re.match(r'(\d+) people by levels from the (street|roof)$',l.strip())
        if m: k=(int(m[1]),m[2]); continue
        m=re.search(r'side by side: a frame every ([\d.]+) ms \(95% ([\d.]+), 99% ([\d.]+)\), a tick every ([\d.]+) ms \(95% ([\d.]+)',l)
        if m and k in r: r[k].update(sf=float(m[1]),s95=float(m[2]),s99=float(m[3]),st=float(m[4]))
        m=re.match(r'\s+([\d.]+) ms (\S.*)$',l)
        if m and k in r and 'times a frame' not in l: r[k]['pass'][m[2].strip()]=float(m[1])
        m=re.match(r'\s+([a-z_.]+): (\d+) \(95% (\d+)\)',l)
        if m and k in r: r[k][m[1]]=float(m[2])
    return r
for m in ('rays','maps'):
    A=[read(f'{O}crowd-{m}-A-{i}.txt') for i in (1,2)]; B=[read(f'{O}crowd-{m}-B-{i}.txt') for i in (1,2)]; print('##',m)
    for k in A[0]:
        print(k,' | '.join(f"{n} A {A[0][k].get(n)} {A[1][k].get(n)} B {B[0][k].get(n)} {B[1][k].get(n)}" for n in ('frame','f95','tick','draw','gpu','g95')))
        print('   side by side',' | '.join(f"{n} A {A[0][k].get(n)} {A[1][k].get(n)} B {B[0][k].get(n)} {B[1][k].get(n)}" for n in ('sf','s95','s99','st')))
        e=[n for n in A[0][k] if '.' in n]; 
        if k[0] and e: print('   ',' | '.join(f"{n} A {A[0][k].get(n)} {A[1][k].get(n)} B {B[0][k].get(n)} {B[1][k].get(n)}" for n in e))
        if k[0]==10000:
            N=set().union(*[set(x[k]['pass']) for x in A+B]); print('    passes:',' | '.join(f"{n} A {A[0][k]['pass'].get(n)} {A[1][k]['pass'].get(n)} B {B[0][k]['pass'].get(n)} {B[1][k]['pass'].get(n)}" for n in sorted(N)))
