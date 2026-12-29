# offsets.py <labels>: median over the 7 views of passes that no step touches, per build and round; shows whether a whole run was faster
import json,glob,sys,statistics as st,os
R="D:/pulsar-builds/jobs/vg-slower/runs"
K="TOTAL GBuffer DirectShade DirectReuse DeferredLight PostProcess Denoise GtaoPass HiZBuild VgHizLate VgBvh VgCullEarly".split()
print("| run | "+" | ".join(K)+" |"); print("|---"*(len(K)+1)+"|")
for l in sys.argv[1].split(","):
    for d in sorted(glob.glob(f"{R}/{l}-*")):
        v={}
        for f in glob.glob(d+"/*.json"):
            j=json.load(open(f))
            if isinstance(j,dict) and "gpu_ms" in j:
                for k in K: v.setdefault(k,[]).append(j["gpu_ms"].get(k,0))
        print("| "+os.path.basename(d)+" | "+" | ".join(f"{st.mean(v[k]):.3f}" for k in K)+" |")
