"""wakeat.py <flight.json> <wake.json> <out.json>: when the waves wake up in a flight (WaterSim runs in every frame again after resting in most), and the same flight with 64 pictures in a row around that"""
import json,sys
d=json.load(open(sys.argv[1],encoding='utf-8')); T=[]
N=d['gpu_passes']; w=N.index('WaterSim')
for f in d['frames']:
    g=f.get('gpu_passes')
    if g: T.append((f['seconds'],(g[w] if w<len(g) else 0) or 0))
top=sorted(x for _,x in T)[-len(T)//10]; on=[x>top*.5 for _,x in T]; print(len(T),'frames with GPU times, WaterSim high',round(top,3))
runs=[]; 
for i in range(8,len(T)-12):
    if all(on[i:i+12]) and sum(on[i-8:i])<=3 and T[i][0]>=3: runs.append(T[i][0])
print('share of frames with the waves running, a second each:',[(s,round(sum(o for (t,_),o in zip(T,on) if s<=t<s+1)/max(1,sum(s<=t<s+1 for t,_ in T)),2)) for s in range(0,22)])
print('wakes at',runs[:10]); at=runs[0] if runs else None
if at is None: sys.exit('never saw it wake')
w=json.load(open(sys.argv[2])); w['captures']=[round(at+(i-20)/60+.001,4) for i in range(64)]; json.dump(w,open(sys.argv[3],'w'))
