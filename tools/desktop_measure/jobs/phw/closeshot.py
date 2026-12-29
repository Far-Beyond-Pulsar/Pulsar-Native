"""closeshot.py <out> <picture>: when a safety run ends, pictures the editor's window 4 s and 9 s later, while drive.py waits for it to close."""
import re, sys, time
src = open(r"D:\pulsar-builds\jobs\editor-fps\drive.py", encoding="utf-8").read(); g = {}
exec("import os,struct,zlib,time\n" + src[src.index("def window_grab("):src.index("def setting(m, owner")], g)
out, pic = sys.argv[1:]; t = time.time()
while time.time() - t < 3000:
    s = open(out, encoding="utf-8", errors="replace").read()
    if re.search(r"\] SAFETY \S+ \{", s): break
    time.sleep(.3)
pid = int(re.search(r"editor pid (\d+)", s)[1])
for n in (4, 9): time.sleep(4.5); print(n, g["window_shot"](pid, f"{pic}-{n}s.png"), flush=True)
