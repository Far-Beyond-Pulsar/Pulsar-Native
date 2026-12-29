"""dlls.py <out folder> <exe>... -- <folder>...: copies the exes' DLLs, and theirs, found in the folders (the first folder that has one wins), out of the import and delay-import tables. Standard library only."""
import sys,struct,os,shutil
i=sys.argv.index('--'); out,exes,dirs=sys.argv[1],sys.argv[2:i],sys.argv[i+1:]
def imports(p):
    d=open(p,'rb').read(); pe=struct.unpack_from('<I',d,60)[0]; ns,=struct.unpack_from('<H',d,pe+6); oh,=struct.unpack_from('<H',d,pe+20); o=pe+24; assert struct.unpack_from('<H',d,o)[0]==0x20b
    S=[struct.unpack_from('<IIII',d,o+oh+40*k+8) for k in range(ns)]
    def at(r):
        for vs,va,rs,rp in S:
            if va<=r<va+max(vs,rs): return r-va+rp
    names=[]
    for idx,size,off in ((1,20,12),(13,32,4)):
        r,_=struct.unpack_from('<II',d,o+112+8*idx)
        if not r: continue
        q=at(r)
        while True:
            n,=struct.unpack_from('<I',d,q+off)
            if not n: break
            z=at(n); names.append(d[z:d.index(b'\0',z)].decode()); q+=size
    return names
todo=list(exes); seen={}
while todo:
    for n in imports(todo.pop()):
        if n.lower() in seen: continue
        f=next((os.path.join(D,n) for D in dirs if os.path.exists(os.path.join(D,n))),None); seen[n.lower()]=f
        if f: shutil.copy2(f,out); todo.append(f)
print('copied',sorted(os.path.basename(v) for v in seen.values() if v))
