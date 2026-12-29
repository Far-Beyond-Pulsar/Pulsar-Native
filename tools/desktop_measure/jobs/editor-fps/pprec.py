"""pprec.py: reads the raw spans of a .pprec recording (the layout of profiling_store's format.rs and model.rs). load(path) -> (lanes, [(lane, depth, start_ns, duration_ns, self_ns, name, thread)])"""
import struct
class D:
    def __init__(s,b): s.b=b; s.p=0
    def var(s):
        b=s.b; p=s.p; v=b[p]; p+=1
        if v>=128:
            v&=127; k=7
            while 1:
                c=b[p]; p+=1; v|=(c&127)<<k; k+=7
                if c<128: break
        s.p=p; return v
    def ivar(s): v=s.var(); return (v>>1)^-(v&1)
    def str(s): n=s.var(); r=s.b[s.p:s.p+n]; s.p+=n; return r.decode('utf-8','replace')
    def u8(s): s.p+=1; return s.b[s.p-1]
M=(1<<64)-1
def load(path):
    f=open(path,'rb').read(); assert f[:8]==b'PPREC\0\0\x01' and f[-8:]==b'PPRECEND'
    at,=struct.unpack('<Q',f[-16:-8]); assert f[at:at+4]==b'PBLK' and f[at+4]==12; n,=struct.unpack('<I',f[at+16:at+20]); d=D(f[at+40:at+40+n])
    for _ in range(4): d.var()
    S=[d.str() for _ in range(d.var())]; lanes=[[d.var() for _ in range(5)] for _ in range(d.var())]; tracks=[(d.var(),d.var()) for _ in range(d.var())]
    def chunks():
        o=0; r=[]
        for _ in range(d.var()): o+=d.ivar(); l=d.var(); d.var(); d.var(); d.var(); r.append((o,l))
        return r
    out=[]
    for lane,depth in tracks:
        raw=chunks(); chunks(); k=d.u8()
        for i in range(8):
            if k&(1<<i): chunks()
        for o,l in raw:
            q=D(f[o:o+l])
            for _ in range(q.var()): q.str()
            t=0; c=0
            for _ in range(q.var()):
                t+=q.ivar(); u=q.var(); ch=q.var(); q.ivar(); q.var(); nm=q.var(); th=q.var(); q.var(); q.var(); q.var()
                out.append((lane,depth,t&M,u,u-ch,S[nm],S[th]))
    return [(l[0],l[1],S[l[2]],S[l[3]]) for l in lanes],out
