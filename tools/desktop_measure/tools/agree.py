"""agree.py <folder> <program> [library loaded at run time]...: do the program and the libraries beside it, as far as it loads them, really belong together? Prints what one needs and another lacks; exit 1 then. Cargo writes some libraries of different package selections to one file name."""
import struct,sys,os,re
def pe(p):
    d=open(p,'rb').read(); o=struct.unpack_from('<I',d,60)[0]; n=struct.unpack_from('<H',d,o+6)[0]; oh=struct.unpack_from('<H',d,o+20)[0]; opt=o+24
    S=[struct.unpack_from('<IIII',d,opt+oh+40*i+8) for i in range(n)]
    def f(r):
        for vs,va,rs,ro in S:
            if va<=r<va+max(vs,rs): return ro+r-va
    def s(r): a=f(r); return d[a:d.index(b'\0',a)].decode()
    ex,im=struct.unpack_from('<I',d,opt+112)[0],struct.unpack_from('<I',d,opt+120)[0]; E=set(); I={}
    if ex:
        a=f(ex); c=struct.unpack_from('<I',d,a+24)[0]; t=f(struct.unpack_from('<I',d,a+32)[0]); E={s(struct.unpack_from('<I',d,t+4*i)[0]) for i in range(c)}
    a=f(im)
    while 1:
        t,_,_,nm,ft=struct.unpack_from('<IIIII',d,a); a+=20
        if not nm: break
        q=f(t or ft); L=[]
        while 1:
            v=struct.unpack_from('<Q',d,q)[0]; q+=8
            if not v: break
            if not v>>63: L.append(s(v+2))
        I[s(nm).lower()]=L
    return E,I
K=sys.argv[1]; todo=list(sys.argv[2:]); P={}; bad=0
def g(n):
    if n not in P: P[n]=pe(os.path.join(K,n))
    return P[n]
seen=set(todo)
while todo:
    n=todo.pop()
    for m,L in g(n)[1].items():
        if re.search(r"-[0-9a-f]{16}\.dll$",m) and not m.startswith("std-") and not os.path.exists(os.path.join(K,m)): bad=1; print(n,"needs",m,"which is not there")
        if m in ("directml.dll","dxcompiler.dll") or not os.path.exists(os.path.join(K,m)): continue
        if m not in seen: seen.add(m); todo.append(m)
        x=[i for i in L if i not in g(m)[0]]
        if x: bad=1; print(n,"needs",len(x),"of",len(L),"that",m,"lacks, e.g.",x[0][:80])
print("they agree:" if not bad else "THEY DO NOT AGREE:",", ".join(sorted(seen))); sys.exit(bad)
