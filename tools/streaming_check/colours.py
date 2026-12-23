"""TEST ONLY. The colours of a timing run's pictures: `colours.py <run folder>`. Also writes each picture as a .png."""
import os, re, struct, sys, zlib
SPOTS = {'back1_1400m': {'limestone': (1341, 671), 'marble': (447, 616), 'flame': (211, 524)},
         'cross1_2100m': {'limestone': (1240, 300), 'marble': (260, 790), 'oak': (375, 610)},
         'start': {'limestone': (1450, 530)}, 'start_again': {'limestone': (1450, 530)},
         'edge_ground': {'limestone': (1250, 840), 'marble': (440, 600)}}
for file in sorted(os.listdir(sys.argv[1])):
    m = re.fullmatch(r'(.+)_(\d+)x(\d+)_(\w+)\.raw', file)
    if not m: continue
    name, w, h, form = m[1], int(m[2]), int(m[3]), m[4]
    data = bytearray(open(os.path.join(sys.argv[1], file), 'rb').read())
    if form.startswith('Bgra'): data[0::4], data[2::4] = data[2::4], data[0::4]
    data[3::4] = b'\xff' * (w * h)
    rows = b''.join(b'\0' + bytes(data[y * w * 4:(y + 1) * w * 4]) for y in range(h))
    part = lambda k, d: struct.pack('>I', len(d)) + k + d + struct.pack('>I', zlib.crc32(k + d))
    with open(os.path.join(sys.argv[1], name + '.png'), 'wb') as f:
        f.write(b'\x89PNG\r\n\x1a\n' + part(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0)) + part(b'IDAT', zlib.compress(rows, 1)) + part(b'IEND', b''))
    for what, (x, y) in SPOTS.get(name, {}).items():
        x, y = x * w // 1600, y * h // 900
        box = [data[((y + j) * w + x + i) * 4 + c] for c in range(3) for j in range(-2, 3) for i in range(-2, 3)]
        print(name, what, [sum(box[c * 25:c * 25 + 25]) // 25 for c in range(3)])
print('back1_1400m, right / wrong (brown): limestone 94,86,71 / 68,53,34; marble 128,124,118 / 86,75,62; flame 130,100,38 / 70,53,31')
