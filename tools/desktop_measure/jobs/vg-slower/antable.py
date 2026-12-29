import re
R="D:/pulsar-builds/jobs/vg-slower/logs/an/"; V=[("A1","1-A1"),("N1","0-N1"),("N2","0-N2"),("A2","0-A2")]; D={}; K=[]
for n,f in V:
    cur=None
    for x in open(R+f+".log",encoding="utf-8",errors="replace"):
        r=re.match(r"(\d+) people by levels from the (street|roof) \(.*\): frame ([\d.]+) ms \(95% ([\d.]+)\), tick ([\d.]+), draw ([\d.]+), graphics card ([\d.]+) \(95% ([\d.]+)\)",x)
        if r:
            cur=(r[1],r[2]); D[cur,n]=dict(zip(["frame","frame95","tick","draw","card","card95"],map(float,r.groups()[2:]))); continue
        g=re.match(r"\s+([\d.]+) ms ([A-Z_].*)$",x)
        if g and cur: D[cur,n][g[2].strip()]=float(g[1])
        elif not re.match(r"\s+\S+: ",x): cur=None
cs=sorted({c for c,_ in D},key=lambda c:(int(c[0]),c[1]!="street"))
print("people,view,measure,A1,N1,N2,A2")
for c in cs:
    ks=[]
    for n,_ in V:
        for k in D[c,n]:
            if k not in ks: ks.append(k)
    for k in ks: print(",".join([*c,k]+[("%.3f"%D[c,n][k] if k in D[c,n] else "-") for n,_ in V]))
