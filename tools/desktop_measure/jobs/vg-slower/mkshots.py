import json,sys
src,out,reps=sys.argv[1],sys.argv[2],int(sys.argv[3])
want="hero-lucy hero-thai hero-green-dragon-closeup hero-canopy hero-courtyard crowd-forest normal-overview".split()
by={s["name"]:s for s in json.load(open(src))["shots"]}
miss=[w for w in want if w not in by]; print("missing:",miss); print({w:(by[w].get("settle_frames"),by[w].get("debug_view"),by[w].get("resolution")) for w in want if w in by})
shots=[]
for r in range(reps):
    for w in want:
        s=dict(by[w]); s["settle_frames"]=240; s["resolution"]=[1920,1080]; s["format"]="jpg"
        if r: s["name"]=f"{w}~{r+1}"
        shots.append(s)
json.dump({"shots":shots},open(out,"w"),indent=1)
