"""Throwaway: reads the PROBE and GRID lines of one level."""
import sys, collections, statistics as st
for name in sys.argv[1:]:
    P, G = collections.defaultdict(list), []
    for l in open(name, encoding="utf8", errors="replace"):
        i = l.find("PROBE|"); g = l.find("GRID|")
        if i >= 0:
            q = l[i:].strip().split("|")
            if len(q) == 6: P[q[2]].append(tuple(float(v) for v in [q[1], *q[3:]]))
        elif g >= 0: G.append(l[g:].strip())
    print("=====", name)
    for k, v in P.items():
        r = lambda t: " ".join(f"{x:.3f}" for x in t[1:]); step = [max(abs(b[i] - a[i]) for i in (1, 2, 3)) for a, b in zip(v, v[1:])]
        print(f"{k:14} n={len(v):5} t {v[0][0]:.2f}..{v[-1][0]:.2f}  first {r(v[0])}  middle {r(v[len(v)//2])}  last {r(v[-1])}  range " + " ".join(f"{max(x[i] for x in v)-min(x[i] for x in v):.4f}" for i in (1, 2, 3)) + (f"  largest step {max(step):.4f}" if step else ""))
    print("grid lines", len(G)); [print("  ", x) for x in G[:40]]
