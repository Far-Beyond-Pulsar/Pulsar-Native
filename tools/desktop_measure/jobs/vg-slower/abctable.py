# abctable.py rays|norays <passes,comma>: frame, tick, draw, card per version and pass, and passes by A/C
import re,sys,statistics as st
m=sys.argv[1]; Ps=sys.argv[2].split(","); D={}; G={}; V="ABC"
for p in Ps:
    for v in V:
        try: L=open(f"D:/pulsar-builds/jobs/vg-slower/logs/abc/{m}-{p}-{v}.log",encoding="utf-8",errors="replace")
        except FileNotFoundError: continue
        cur=None
        for x in L:
            r=re.match(r"(\d+) people by (levels|clusters) from the (street|roof) \(.*\): frame ([\d.]+) ms \(95% ([\d.]+)\), tick ([\d.]+), draw ([\d.]+), graphics card ([\d.]+) \(95% ([\d.]+)\)",x)
            if r: cur=(int(r[1]),r[2],r[3]); D[cur,v,p]=[float(r[i]) for i in(4,6,7,8,5)]; continue
            g=re.match(r"\s+([\d.]+) ms (\S.*)$",x)
            if g and cur: G.setdefault((cur,g[2].strip()),{})[v,p]=float(g[1])
            elif not g: cur=None
C=sorted({c for c,_,_ in D},key=lambda c:(c[0],c[1]!="levels",c[2]!="street"))
for c in C: print(c,"|"," | ".join(v+": "+"  ".join("/".join(f"{D[c,v,p][i]:.2f}" for p in Ps if (c,v,p) in D) for i in range(5)) for v in V))
print("\nchange against A, mean of passes: frame tick draw card")
for c in C:
    mean=lambda v,i:st.mean(D[c,v,p][i] for p in Ps if (c,v,p) in D)
    print(c," | ".join(f"{v}: "+" ".join(f"{mean(v,i)-mean('A',i):+.2f}" for i in range(4))+f" ({(mean(v,0)/mean('A',0)-1)*100:+.0f}%)" for v in "BC"))
print("\npasses differing A-C by >0.03 in the mean (printed top passes only)")
for (c,k),g in sorted(G.items(),key=lambda t:(C.index(t[0][0]),t[0][1])):
    a=[g[q] for q in g if q[0]=="A"]; e=[g[q] for q in g if q[0]=="C"]
    if a and e and (abs(st.mean(e)-st.mean(a))>.03): print(c,k,"A",a,"C",e,f"{st.mean(e)-st.mean(a):+.3f}")
    elif bool(a)!=bool(e): print(c,k,"only in","A" if a else "C",a or e)
for k in("MeshShadow","VgCullEarly"):
    print("\n"+k); [print(c," | ".join(f"{v} "+"/".join(f"{G[c,k][v,p]:.3f}" for p in Ps if (v,p) in G[c,k]) for v in V)) for c in C if (c,k) in G]
