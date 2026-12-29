"""report.py [folder]: the editor's starts from their own logs. For each engine.log: the renderer's two set-ups ("Initialize Helio renderer": start-up tab, level), from the program's first line to the first of them ready, from asking for the level to its first drawn frame, how often the cache file was read, and what was compiled."""
import glob, os, re, sys
from datetime import datetime
D = sys.argv[1] if len(sys.argv) > 1 else "D:/pulsar-builds/results/boot"
T = lambda l: datetime.fromisoformat(l[:26])
rows = []
for p in sorted(glob.glob(D + "/*-engine.log")):
    L = [l for l in open(p, encoding="utf-8", errors="replace") if re.match(r"\d{4}-\d\d-\d\dT", l)]; t0 = T(L[0])
    init = [(T(l), int(re.search(r"after (\d+)ms", l)[1])) for l in L if "title=Initialize Helio renderer" in l and "finished (Succeeded)" in l]
    asked = next((T(l) for l in L if "queued: Open editor: intel_sponza.level" in l), None)
    built = [i for i, l in enumerate(L) if re.search(r"graph `[^`]*`: \d+ node\(s\) built in", l)]; queued = [i for i, l in enumerate(L) if (m := re.search(r"(\d+) pipeline\(s\) queued by the build", l)) and int(m[1]) > 50]
    after = max((built + queued)[-1:] + queued[-1:] + built[-1:] or [0]); draws = [T(l) for i, l in enumerate(L) if i > after and (m := re.search(r"\[RenderGraph\] (\d+) scheduled", l)) and int(m[1]) > 50]
    drew = draws[0] if draws else None; s = lambda a, b: round((b - a).total_seconds(), 2) if a and b else None
    comp = re.findall(r"(?:render|compute) pipeline `([^`]*)` took (\d+) ms", "".join(L)); names = {}
    for n, ms in comp: names.setdefault(n, []).append(int(ms))
    r = dict(log=os.path.basename(p)[:-11], setups=[x[1] for x in init], start_to_ready=s(t0, init[0][0]) if init else None, asked_to_frame=s(asked, drew), start_to_frame=s(t0, drew), cache_reads=sum("driver pipeline cache:" in l and "loaded" in l or "driver pipeline cache: starting empty" in l for l in L), slow_compiles=len(comp), compile_s=round(sum(int(x[1]) for x in comp) / 1000, 1), twice=sum(len(v) > 1 for v in names.values()), stalled=sum("stalled: " in l for l in L), held=[int(float(x)) for x in re.findall(r"held the UI thread for ([\d.]+)ms", "".join(L)) if float(x) > 500], errors=sum(" ERROR " in l for l in L))
    rows.append(r); print(" ".join(f"{k}={v}" for k, v in r.items()))
    for i in queued + built: print("    " + re.sub(r"^.*?(graph `|\d+ pipeline\(s\))", r"\1", L[i].strip())[:230])
for a in ("dx12", "vulkan"):
    for k in "OE":
        q = [r for r in rows if re.fullmatch(rf"full-{a}-[1-6]-{k}", r["log"])]
        if q: print(a, k, len(q), "starts:", {n: (round(sum(r[n] for r in q) / len(q), 2), [r[n] for r in q]) for n in ("start_to_ready", "asked_to_frame", "start_to_frame", "cache_reads") if all(r[n] is not None for r in q)}, "set-ups", [[r["setups"][i] for r in q if len(r["setups"]) > i] for i in (0, 1)])
