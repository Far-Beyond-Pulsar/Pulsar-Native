"""picstat.py <picture.png> [halves|rgb]: width, height, mean, spread, tiles of 16 with detail, colours; or mean, upper half, lower half, highest; or the mean of each channel. Standard library only (no Pillow on this PC)."""
import sys, os
sys.path.insert(0, "D:/pulsar-builds/tools")
from pngx import read
w, h, b, rows = read(sys.argv[1]); mode = sys.argv[2] if len(sys.argv) > 2 else ""
g = [bytes((r * 299 + v * 587 + u * 114) // 1000 for r, v, u in zip(l[0::b], l[min(1, b - 1)::b], l[min(2, b - 1)::b])) for l in rows]
def stat(x0, y0, x1, y1):
    n = [0] * 256
    for l in g[y0:y1]:
        q = l[x0:x1]
        for v in set(q): n[v] += q.count(v)
    c = max(1, sum(n)); m = sum(k * v for k, v in enumerate(n)) / c
    return m, (sum(v * (k - m) ** 2 for k, v in enumerate(n)) / c) ** .5, max((k for k, v in enumerate(n) if v), default=0)
if mode == "halves": print(round(stat(0, 0, w, h)[0], 1), round(stat(0, 0, w, h // 2)[0], 1), round(stat(0, h // 2, w, h)[0], 1), stat(0, 0, w, h)[2])
elif mode == "rgb": print([round(sum(sum(l[c::b]) for l in rows) / (w * h), 2) for c in range(3)])
else:
    m, s, _ = stat(0, 0, w, h); tiles = sum(stat(w * x // 4, h * y // 4, w * (x + 1) // 4, h * (y + 1) // 4)[1] > 2 for y in range(4) for x in range(4))
    print(w, h, round(m, 1), round(s, 1), tiles, len({bytes(rows[h * y // 256][w * x // 256 * b:w * x // 256 * b + 3]) for y in range(256) for x in range(256)}))
