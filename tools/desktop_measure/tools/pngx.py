"""pngx.py <in.png> <out.png> [gain] [shrink]: brighten and shrink a picture; prints mean and highest. Standard library only."""
import sys,zlib,struct
def read(p):
    d=open(p,'rb').read(); i=8; z=b''
    while i<len(d):
        n,t=struct.unpack('>I4s',d[i:i+8]); c=d[i+8:i+8+n]
        if t==b'IHDR': w,h,bit,col=struct.unpack('>IIBB',c[:10])
        if t==b'IDAT': z+=c
        i+=12+n
    b={2:3,6:4,0:1}[col]; assert bit==8; s=w*b; r=zlib.decompress(z); prev=bytearray(s); out=[]
    for y in range(h):
        f=r[y*(s+1)]; l=bytearray(r[y*(s+1)+1:(y+1)*(s+1)])
        if f==1:
            for x in range(b,s): l[x]=(l[x]+l[x-b])&255
        elif f==2:
            for x in range(s): l[x]=(l[x]+prev[x])&255
        elif f==3:
            for x in range(s): l[x]=(l[x]+(((l[x-b] if x>=b else 0)+prev[x])>>1))&255
        elif f==4:
            for x in range(s):
                a=l[x-b] if x>=b else 0; u=prev[x]; c=prev[x-b] if x>=b else 0; p=a+u-c; pa,pb,pc=abs(p-a),abs(p-u),abs(p-c)
                l[x]=(l[x]+(a if pa<=pb and pa<=pc else u if pb<=pc else c))&255
        out.append(l); prev=l
    return w,h,b,out
if __name__=='__main__':
    w,h,b,o=read(sys.argv[1]); g=float(sys.argv[3]) if len(sys.argv)>3 else 1; k=int(sys.argv[4]) if len(sys.argv)>4 else 1
    m=[sum(sum(l[c::b]) for l in o)/(w*h) for c in range(min(b,3))]; print('mean',[round(x,2) for x in m],'highest',max(max(l[c::b]) for l in o for c in range(min(b,3))))
    t=bytes(min(255,int(v*g)) for v in range(256)); rows=[]
    for y in range(0,h,k):
        l=o[y]; px=bytearray(((w+k-1)//k)*3)
        for c in range(3): px[c::3]=l[min(c,b-1)::b*k]
        rows.append(b'\0'+bytes(px).translate(t))
    ch=lambda t,c: struct.pack('>I',len(c))+t+c+struct.pack('>I',zlib.crc32(t+c))
    open(sys.argv[2],'wb').write(b'\x89PNG\r\n\x1a\n'+ch(b'IHDR',struct.pack('>IIBBBBB',(w+k-1)//k,len(rows),8,2,0,0,0))+ch(b'IDAT',zlib.compress(b''.join(rows)))+ch(b'IEND',b''))
