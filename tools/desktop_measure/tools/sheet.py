"""sheet.py <out.png> <columns> <shrink> <x0,y0,x1,y1|all> <picture>...: pictures side by side, cropped and averaged down, 8 px apart, in reading order. Standard library only."""
import sys, zlib, struct
from multiprocessing import Pool
sys.path.insert(0, 'D:/pulsar-builds/tools')
from pngx import read
def tile(a):
    p, k, box = a; w, h, b, rows = read(p); x0, y0, x1, y1 = (0, 0, w, h) if box == 'all' else map(int, box.split(','))
    W, H = (x1 - x0) // k, (y1 - y0) // k; out = []
    for y in range(H):
        L = [rows[y0 + y * k + j] for j in range(k)]; o = bytearray(W * 3)
        for c in range(3):
            s = [l[(x0 + i) * b + min(c, b - 1):(x0 + i + W * k) * b:b * k] for l in L for i in range(k)]; o[c::3] = bytes(sum(v) // (k * k) for v in zip(*(q[:W] for q in s)))
        out.append(bytes(o))
    return W, H, out
if __name__ == '__main__':
    out, n, k, box, *P = sys.argv[1:]; n, k = int(n), int(k)
    with Pool(8) as q: T = q.map(tile, [(p, k, box) for p in P])
    W, H = T[0][:2]; R = (len(T) + n - 1) // n; TW = n * W + (n - 1) * 8; gap = b'\0' + bytes([40]) * (TW * 3); lines = []
    for r in range(R):
        if r: lines += [gap] * 8
        row = T[r * n:(r + 1) * n]
        for y in range(H): lines.append(b'\0' + bytes([40, 40, 40] * 8).join([t[2][y] for t in row] + [bytes(W * 3)] * (n - len(row))))
    ch = lambda t, c: struct.pack('>I', len(c)) + t + c + struct.pack('>I', zlib.crc32(t + c))
    open(out, 'wb').write(b'\x89PNG\r\n\x1a\n' + ch(b'IHDR', struct.pack('>IIBBBBB', TW, len(lines), 8, 2, 0, 0, 0)) + ch(b'IDAT', zlib.compress(b''.join(lines), 6)) + ch(b'IEND', b'')); print(out, TW, len(lines))
