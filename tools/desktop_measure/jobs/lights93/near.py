"""near.py <results folder>: the bar's close-up, the GPU passes that matter and any whose runs of one version agree while the versions differ by over 0.03 ms, in the order the runs were made; the frame is the sum of the passes"""
import re,sys,glob,os
O=sys.argv[1]
for a in ("dx12","vulkan"):
    fs=sorted(glob.glob(f"{O}/near-{a}-*.log")); R=[{m[0].strip():float(m[1]) for m in re.findall(r"^\[timings\] (.+?) ([-\d.]+) ms",open(f,encoding="utf-8",errors="replace").read(),re.M)} for f in fs]
    if len(R)<4: print(a,"only",len(R),"runs"); continue
    K=[os.path.basename(f)[6+len(a):-4].split("-",1)[1] for f in fs]; U=list(dict.fromkeys(K)); print("==",a," ".join(K),"| means of",*U)
    show=lambda n,v: print(f"{n:28}",*(f"{x:7.3f}" for x in v),"|",*(f"{sum(x for x,k in zip(v,K) if k==u)/K.count(u):7.3f}" for u in U))
    for n in sorted(set().union(*R)):
        v=[r.get(n,0) for r in R]; m=[sum(x for x,k in zip(v,K) if k==u)/K.count(u) for u in U]
        if n in ("DeferredLight","TransparentPass","TransparentFeedbackPass") or (max(m)-min(m)>.03 and not n.startswith("__")): show(n,v)
    show("frame",[sum(x for n,x in r.items() if not n.startswith("__")) for r in R])
