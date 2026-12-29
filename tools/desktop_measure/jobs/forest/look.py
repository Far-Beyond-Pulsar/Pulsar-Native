import struct,math
b=open(r"D:/pulsar-builds/projects/forest-ref/scene/forest_ref_sets.meshinstances","rb").read()
v,ns,nc,nr=struct.unpack_from("<4I",b,8); a,c,r,n=struct.unpack_from("<4Q",b,24)
for s in range(ns):
    no,nl,fc,cc,fr,rc,_,_=struct.unpack_from("<8I",b,a+32*s); P=[struct.unpack_from("<3f",b,r+32*(fr+i)) for i in range(rc)]
    q=sorted(P,key=lambda p:math.hypot(p[0]-40,p[2]-62))[:4]; ys=sorted(p[1] for p in P)
    print(b[n+no:n+no+nl].decode(),rc,"y",[round(ys[int(k*(rc-1))],1) for k in (0,.1,.5,.9,1)],"near",[tuple(round(v,1) for v in p) for p in q])
