"""litreport.py <results folder>: lit Sponza's GPU passes in each run (lit-<api>-<n>-<version>.json), the light and glass passes and any whose versions differ by over 0.03 ms."""
import json,sys,glob,os
O=sys.argv[1]
for a in ("dx12","vulkan"):
    R=[json.load(open(f)) for f in sorted(glob.glob(f"{O}/lit-{a}-*.json"))]
    if len(R)<4: print("lit",a,"only",len(R),"runs"); continue
    K=[r["tag"].split("-")[3] for r in R]; U=list(dict.fromkeys(K)); print("== lit Sponza",a,*K,"| means of",*U,"|",R[0]["summary"]["res"],R[0]["summary"]["up"])
    show=lambda n,v: print(f"{n:34}",*(f"{x or 0:7.3f}" for x in v),"|",*(f"{sum(x or 0 for x,k in zip(v,K) if k==u)/K.count(u):7.3f}" for u in U))
    for n in sorted(set().union(*(r["passes"] for r in R))):
        v=[r["passes"].get(n,0) for r in R]; m=[sum(x for x,k in zip(v,K) if k==u)/K.count(u) for u in U]
        if n=="DeferredLight" or n.startswith("Transparent") or (max(m)-min(m)>.03 and not n.startswith("__")): show(n,v)
    for n in ("gpu_ms","cpu_ms","fps"): show("whole frame "+n,[r["summary"][n] for r in R])
    print("  passes that never changed while measured:",[r["maybe_old"] for r in R])
