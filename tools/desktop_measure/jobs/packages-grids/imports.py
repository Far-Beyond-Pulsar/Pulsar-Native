import struct,os,subprocess,sys
def imps(p):
    d=open(p,'rb').read(); pe=struct.unpack_from('<I',d,0x3c)[0]; n=struct.unpack_from('<H',d,pe+6)[0]; so=struct.unpack_from('<H',d,pe+20)[0]
    rva=struct.unpack_from('<I',d,pe+24+112+8)[0]
    if not rva: return []
    S=[struct.unpack_from('<IIII',d,pe+24+so+i*40+8) for i in range(n)]
    off=lambda r:next(r-va+ra for vs,va,rs,ra in S if va<=r<va+max(vs,rs))
    o=off(rva); out=[]
    while True:
        nm=struct.unpack_from('<I',d,o+12)[0]
        if not nm: return out
        a=off(nm); out.append(d[a:d.index(b'\0',a)].decode()); o+=20
lib=subprocess.run(["rustc","--print","target-libdir"],capture_output=True,text=True).stdout.strip()
g=r"D:\pulsar-builds\target-8\game\release"; dirs=[g,g+r"\deps",lib,r"C:\Windows\System32"]
seen=set(); todo=[g+r"\packages_grids_talk.exe"]; print("libdir",lib)
while todo:
    p=todo.pop()
    for i in imps(p):
        if i.lower() in seen or i.lower().startswith(('api-ms','ext-ms')): continue
        seen.add(i.lower()); f=next((os.path.join(x,i) for x in dirs if os.path.exists(os.path.join(x,i))),None)
        if not f: print("MISSING",i,"needed by",os.path.basename(p))
        elif 'System32' not in f: print("found",f); todo.append(f)
