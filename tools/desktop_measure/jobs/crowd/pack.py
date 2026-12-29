"""pack.py <run>...: the 40 street pictures of each run cut to x 0..1920, y 420..660, lossless, in results/crowd/send/npcs-crowd-<run>.zip"""
import sys,zlib,struct,zipfile,io,os; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
O='D:/pulsar-builds/results/crowd/'; os.makedirs(O+'send',exist_ok=True); ch=lambda t,d: struct.pack('>I',len(d))+t+d+struct.pack('>I',zlib.crc32(t+d))
for r in sys.argv[1:]:
    with zipfile.ZipFile(f'{O}send/npcs-crowd-{r}.zip','w',zipfile.ZIP_STORED) as z:
        for i in range(1,41):
            n=f'crowd_10000_street_{i:03}.png'; w,h,c,R=read(f'{O}{r}/{n}'); assert (w,h)==(1920,1080) and c in (3,4),(w,h,c)
            z.writestr(n,b'\x89PNG\r\n\x1a\n'+ch(b'IHDR',struct.pack('>IIBBBBB',1920,240,8,2 if c==3 else 6,0,0,0))+ch(b'IDAT',zlib.compress(b''.join(b'\0'+bytes(q) for q in R[420:660]),9))+ch(b'IEND',b''))
    print(r,os.path.getsize(f'{O}send/npcs-crowd-{r}.zip')//1024,'KB')
