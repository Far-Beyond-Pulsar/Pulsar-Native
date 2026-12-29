"""blog: ed.py hold <project> <minutes> <tag>  (inside gpu.sh, from slots/1): starts my editor in the background, keeps it until the time is up or `end`.
   ed.py call <tool> [json] | win <png> | rec <mp4> <seconds> [x y w h] | end   beside a held editor. Standard library only. Own window only."""
import ctypes, glob, json, os, shutil, struct, subprocess, sys, threading, time, urllib.request, zlib
from ctypes import wintypes as w
J = "D:/pulsar-builds/jobs/blog-pictures"; SLOT = os.environ.get("BLOG_CWD", "D:/pulsar-builds/slots/1"); REL = os.environ.get("BLOG_REL", "D:/pulsar-builds/target-1/release")
DATA = "D:/pulsar-builds/home-1/AppData/Roaming/Pulsar/Pulsar_Engine/data"; HELD = J + "/held.json"; END = J + "/end"; LOGS = J + "/logs"
FF = "ffmpeg"; T0 = time.time()
def say(*a): print(f"[{time.time()-T0:6.1f}]", *a, flush=True)

class Mcp:
    def __init__(s, url, token): s.url, s.token, s.n = url, token, 0
    def rpc(s, method, params, timeout=180):
        s.n += 1; body = json.dumps({"jsonrpc": "2.0", "id": s.n, "method": method, "params": params}).encode()
        r = urllib.request.Request(s.url, body, {"Authorization": "Bearer " + s.token, "Content-Type": "application/json", "Accept": "application/json"})
        with urllib.request.urlopen(r, timeout=timeout) as f: d = json.loads(f.read())
        if "error" in d: raise RuntimeError(f"{method} {params.get('name')}: {d['error']}")
        return d["result"]
    def call(s, name, /, timeout=180, **args):
        r = s.rpc("tools/call", {"name": name, "arguments": args}, timeout)
        text = "\n".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        if r.get("isError"): raise RuntimeError(f"{name}: {text[:1500]}")
        sc = r.get("structuredContent")
        if sc is None:
            try: sc = json.loads(text)
            except Exception: sc = {"text": text}
        return sc

u, g = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32")
try: ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
except OSError: pass
for f in (u.GetWindowDC, g.CreateCompatibleDC, g.CreateDIBSection, g.SelectObject): f.restype = ctypes.c_void_p
g.CreateCompatibleDC.argtypes = [ctypes.c_void_p]; g.SelectObject.argtypes = [ctypes.c_void_p] * 2; u.GetWindowDC.argtypes = [w.HWND]
g.CreateDIBSection.argtypes = [ctypes.c_void_p, ctypes.c_void_p, w.UINT, ctypes.c_void_p, ctypes.c_void_p, w.DWORD]
u.PrintWindow.argtypes = [w.HWND, ctypes.c_void_p, w.UINT]
ENUM = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
def windows_of(pid):
    out = []
    def each(h, _):
        q = w.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(q))
        if q.value == pid and u.IsWindowVisible(h):
            t = ctypes.create_unicode_buffer(200); u.GetWindowTextW(h, t, 200); r = w.RECT(); u.GetWindowRect(h, ctypes.byref(r)); out.append((h, t.value, r.right - r.left, r.bottom - r.top))
        return True
    u.EnumWindows(ENUM(each), 0); return out
class Grab:
    """PrintWindow of one window of my own process into a buffer: works behind other windows, never sees the desktop."""
    def __init__(s, h, W, H):
        s.h, s.W, s.H = h, W, H; s.dc = u.GetWindowDC(h); s.m = g.CreateCompatibleDC(s.dc); p = ctypes.c_void_p()
        s.b = g.CreateDIBSection(s.m, struct.pack("<IiiHHIIiiII", 40, W, -H, 1, 32, 0, 0, 0, 0, 0, 0), 0, ctypes.byref(p), None, 0)
        g.SelectObject(s.m, s.b); s.view = (ctypes.c_char * (W * H * 4)).from_address(p.value)
    def frame(s): ok = u.PrintWindow(s.h, s.m, 2); g.GdiFlush(); return ok
def png(path, W, H, raw):
    b = bytearray(raw); rgb = bytearray(W * H * 3); rgb[0::3], rgb[1::3], rgb[2::3] = b[2::4], b[1::4], b[0::4]
    rows = b"".join(b"\0" + bytes(rgb[y * W * 3:(y + 1) * W * 3]) for y in range(H)); c = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    with open(path, "wb") as f: f.write(b"\x89PNG\r\n\x1a\n" + c(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + c(b"IDAT", zlib.compress(rows, 4)) + c(b"IEND", b""))
def main_window(pid): return max(windows_of(pid), key=lambda x: x[2] * x[3])

def resize(pid, W, H): h = main_window(pid)[0]; u.SetWindowPos(h, None, 20, 20, W, H, 0x4 | 0x10); return main_window(pid)   # stays behind, takes no focus

def record(pid, path, seconds, crop=None, fps=30):
    h, title, W, H = main_window(pid); grab = Grab(h, W, H); x, y, cw, ch = crop or (0, 0, W & ~1, H & ~1); raw = path[:-4] + "-raw.mkv"
    p = subprocess.Popen([FF, "-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "bgra", "-s", f"{W}x{H}", "-r", str(fps), "-i", "-", "-vf", f"crop={cw}:{ch}:{x}:{y}",
                          "-c:v", "libx264", "-preset", "ultrafast", "-qp", "8", raw], stdin=subprocess.PIPE)
    import queue, threading; q = queue.Queue(50)
    def drain():
        while (d := q.get()) is not None: p.stdin.write(d)
    th = threading.Thread(target=drain); th.start()
    t0 = time.perf_counter(); late = worst = 0; last = None; same = 0; lates = []
    for n in range(int(seconds * fps)):
        due = t0 + n / fps; now = time.perf_counter()
        if now < due: time.sleep(due - now)
        elif now - due > 1 / fps: late += 1; lates.append(round(n / fps, 1)); worst = max(worst, now - due)
        grab.frame(); data = grab.view.raw; k = zlib.adler32(data[W * 4 * (H // 2):W * 4 * (H // 2 + 60)]); same += k == last; last = k; q.put(data)
    q.put(None); th.join(); p.stdin.close(); p.wait(); say("recorded", raw, f"window {W}x{H} '{title}'", f"{n+1} frames, {late} late by more than a frame (worst {worst*1000:.0f} ms), {same} the same as the one before in the middle band; late at", sorted(set(lates)))

def hold(project, minutes, tag):
    if os.path.exists(END): os.remove(END)
    assert "home-1" in os.environ["APPDATA"], "not the private home"
    libs = subprocess.run(["rustc", "--print", "target-libdir"], capture_output=True, text=True).stdout.strip()
    env = dict(os.environ, PULSAR_BACKGROUND_WINDOWS="1", PULSAR_MCP="1", PULSAR_MCP_PORT="47981"); env["PATH"] = REL + ";" + libs + ";" + env["PATH"]
    out = open(f"{LOGS}/{tag}.out", "wb"); p = subprocess.Popen([REL + "/pulsar_engine.exe", "--skip-compatibility-notice", "--project-path", project], cwd=SLOT, stdout=out, stderr=out, env=env)
    say("editor pid", p.pid); f = f"{DATA}/mcp/endpoint-{p.pid}.json"; end = time.time() + 180
    try:
        while not os.path.exists(f):
            if p.poll() is not None: raise RuntimeError(f"the editor ended by itself, {p.returncode}")
            if time.time() > end: raise RuntimeError("no MCP address")
            time.sleep(.3)
        time.sleep(.5); ep = json.load(open(f)); json.dump({"pid": p.pid, **ep}, open(HELD, "w")); say("MCP up"); end = time.time() + 60 * float(minutes)
        while time.time() < end and not os.path.exists(END) and p.poll() is None: time.sleep(.5)
        say("ending:", "asked" if os.path.exists(END) else "time is up or the editor ended")
    finally:
        if p.poll() is None:
            subprocess.run(["taskkill", "/PID", str(p.pid)], capture_output=True)
            try: p.wait(20)
            except subprocess.TimeoutExpired: subprocess.run(["taskkill", "/F", "/PID", str(p.pid)], capture_output=True); say("had to be ended by force")
        if os.path.exists(HELD): os.remove(HELD)
        say("editor closed", p.poll())

if __name__ == "__main__":
    a = sys.argv[1:]
    if a[0] == "hold": hold(a[1], a[2], a[3])
    elif a[0] == "end": open(END, "w").close()
    else:
        held = json.load(open(HELD)); m = Mcp(held["url"], held["token"])
        if a[0] == "call": print(json.dumps(m.call(a[1], **(json.loads(a[2]) if len(a) > 2 else {})), indent=1)[:12000])
        elif a[0] == "win":
            h, t, W, H = main_window(held["pid"]); s = Grab(h, W, H); s.frame(); png(a[1], W, H, s.view.raw); print(windows_of(held["pid"]))
        elif a[0] == "rec": record(held["pid"], a[1], float(a[2]), tuple(map(int, a[3:7])) if len(a) > 6 else None)
