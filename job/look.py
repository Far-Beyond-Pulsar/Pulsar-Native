"""Looks at an animated menu in the editor and in Play, then in a packaged game.
   look.py editor <editor program> <rustc library folder>   |   look.py game <game program>
Pictures and a report go to $JOB_OUT. Only windows of the programs started here are pictured, never the desktop. Standard library only."""
import glob, json, os, shutil, struct, subprocess, sys, tempfile, time, urllib.request, zlib
OUT = os.environ["JOB_OUT"]; HERE = os.path.dirname(os.path.abspath(__file__)); WIN = os.name == "nt"; T0 = time.time(); bad = []
def say(*a): print(f"[{time.time()-T0:6.1f}]", *a, flush=True)
def check(ok, what): say("ok  " if ok else "BAD ", what); ok or bad.append(what); return ok

if WIN:
    import ctypes; from ctypes import wintypes as w
    u, g = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32")
    try: ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
    except OSError: pass
    for f in (u.GetWindowDC, g.CreateCompatibleDC, g.CreateDIBSection, g.SelectObject): f.restype = ctypes.c_void_p
    g.CreateCompatibleDC.argtypes = [ctypes.c_void_p]; g.SelectObject.argtypes = [ctypes.c_void_p] * 2; u.GetWindowDC.argtypes = [w.HWND]
    g.CreateDIBSection.argtypes = [ctypes.c_void_p, ctypes.c_void_p, w.UINT, ctypes.c_void_p, ctypes.c_void_p, w.DWORD]
    u.PrintWindow.argtypes = [w.HWND, ctypes.c_void_p, w.UINT]; u.ReleaseDC.argtypes = [w.HWND, ctypes.c_void_p]
    g.DeleteObject.argtypes = g.DeleteDC.argtypes = [ctypes.c_void_p]
    u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]; u.SetWindowPos.argtypes = [w.HWND, w.HWND] + [ctypes.c_int] * 4 + [w.UINT]
    ENUM = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def window(pid):
        found = []
        def each(h, _):
            q = w.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(q))
            if q.value == pid and u.IsWindowVisible(h): r = w.RECT(); u.GetWindowRect(h, ctypes.byref(r)); found.append(((r.right - r.left) * (r.bottom - r.top), h, r.right - r.left, r.bottom - r.top))
            return True
        u.EnumWindows(ENUM(each), 0); return max(found)[1:] if found else None
    def picture(pid, path, half=False):
        """PrintWindow of the program's own largest window. Returns (width, height, BGRA) or None."""
        found = window(pid)
        if not found or found[1] < 200: return None
        h, W, H = found; dc = u.GetWindowDC(h); m = g.CreateCompatibleDC(dc); p = ctypes.c_void_p()
        b = g.CreateDIBSection(m, struct.pack("<IiiHHIIiiII", 40, W, -H, 1, 32, 0, 0, 0, 0, 0, 0), 0, ctypes.byref(p), None, 0); old = g.SelectObject(m, b)
        u.PrintWindow(h, m, 2); g.GdiFlush(); raw = ctypes.string_at(p.value, W * H * 4); g.SelectObject(m, old); g.DeleteObject(b); g.DeleteDC(m); u.ReleaseDC(h, dc)
        full = raw
        if half: raw = b"".join(b"".join(raw[y * W * 4 + x * 4:y * W * 4 + x * 4 + 4] for x in range(0, W - 1, 2)) for y in range(0, H - 1, 2)); W, H = W // 2, H // 2
        rgb = bytearray(W * H * 3); rgb[0::3], rgb[1::3], rgb[2::3] = raw[2::4], raw[1::4], raw[0::4]
        rows = b"".join(b"\0" + bytes(rgb[y * W * 3:(y + 1) * W * 3]) for y in range(H)); c = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
        with open(path, "wb") as f: f.write(b"\x89PNG\r\n\x1a\n" + c(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + c(b"IDAT", zlib.compress(rows, 4)) + c(b"IEND", b""))
        return full
    def size(pid):
        """1550x950 at any display scale, behind the other windows and without the focus: what `click` counts on."""
        h = window(pid)[0]; k = u.GetDpiForWindow(h) / 96; u.ShowWindow(h, 4); u.SetWindowPos(h, None, 20, 20, round(1550 * k), round(950 * k), 0x4 | 0x10); say("window", window(pid), "scale", k)
    def click(pid, x, y):
        """A click sent to our own window: the person's mouse does not move."""
        h = window(pid)[0]; k = u.GetDpiForWindow(h) / 96; r, o = w.RECT(), w.POINT(0, 0); u.GetWindowRect(h, ctypes.byref(r)); u.ClientToScreen(h, ctypes.byref(o))
        at = (round(y * k) - (o.y - r.top)) << 16 | (round(x * k) - (o.x - r.left)) & 0xffff
        for message, keys in ((0x200, 0), (0x201, 1), (0x202, 0)): u.PostMessageW(h, message, keys, at); time.sleep(.15)
else:
    def size(pid): pass   # 1600x1000 here, with a shadow of 25 around it
    def click(pid, x, y): subprocess.run(["xdotool", "mousemove", str(x + 25), str(y + 25), "click", "1"])
    def picture(pid, path, half=False): return subprocess.run(["import", "-window", "root", path]).returncode == 0 and open(path, "rb").read() or None   # a virtual screen of our own

def lit(path):
    """Whether the first row of the picture is the level's sky and not the dark loading screen."""
    d = open(path, "rb").read(); W, kind = struct.unpack(">I", d[16:20])[0], d[25]; n = {2: 3, 6: 4}[kind]; at, z = 8, b""
    while at < len(d):
        size_, = struct.unpack(">I", d[at:at + 4])
        if d[at + 4:at + 8] == b"IDAT": z += d[at + 8:at + 8 + size_]
        at += size_ + 12
    row = bytearray(zlib.decompressobj().decompress(z, W * n + 1)); how, row = row[0], row[1:]
    if how in (1, 3, 4):   # the row above the first counts as black
        for i in range(n, len(row)): row[i] = row[i] + (row[i - n] // 2 if how == 3 else row[i - n]) & 255
    blue = row[2::n]; return sum(blue) / len(blue) > 40

def end(p):
    """Close only the program started here."""
    if p.poll() is None:
        subprocess.run(["taskkill", "/PID", str(p.pid)], capture_output=True) if WIN else p.terminate()
        try: p.wait(25)
        except subprocess.TimeoutExpired: p.kill(); say("had to be ended by force")
    say("closed with", p.poll())

def editor(exe, libs):
    work = tempfile.mkdtemp(prefix="menu_"); project = work + "/project"; shutil.copytree(HERE + "/project", project)
    env = dict(os.environ, PULSAR_BACKGROUND_WINDOWS="1", PULSAR_MCP="1", PULSAR_MCP_PORT="47983"); env["PATH"] = os.path.dirname(exe) + os.pathsep + libs + os.pathsep + env["PATH"]
    log = open(OUT + "/editor.log", "wb"); p = subprocess.Popen([exe, "--skip-compatibility-notice", "--project-path", project], stdout=log, stderr=log, env=env); say("editor", p.pid)
    try:
        ep, stop = None, time.time() + 240
        while not ep and p.poll() is None and time.time() < stop:
            time.sleep(1); f = glob.glob((os.environ["APPDATA"] if WIN else os.environ["HOME"] + "/.local") + f"/**/mcp/endpoint-{p.pid}.json", recursive=True)
            if f: time.sleep(.5); ep = json.load(open(f[0]))
        if not check(ep, "the editor starts and answers"): return
        def call(name, **a):
            body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}}).encode()
            r = urllib.request.Request(ep["url"], body, {"Authorization": "Bearer " + ep["token"], "Content-Type": "application/json", "Accept": "application/json"})
            d = json.loads(urllib.request.build_opener(urllib.request.ProxyHandler({})).open(r, timeout=120).read()); r = d.get("result") or {"isError": True, "content": [{"text": str(d)}]}
            return not r.get("isError"), "".join(c.get("text", "") for c in r["content"])
        time.sleep(20); size(p.pid); time.sleep(3)
        for name, path in (("timeline", "ui/Menu.widget"), ("blueprint", "classes/Menu.class")):
            ok, text = call("editor_open_file", path=project + "/" + path); check(ok, f"opens {path}"); time.sleep(8); check(picture(p.pid, f"{OUT}/{name}.png"), f"picture {name}.png")
            if name == "timeline":   # its tab is behind the parameters
                click(p.pid, 420, 646); time.sleep(3); picture(p.pid, f"{OUT}/timeline-2.png")
        ok, text = call("blueprint_search_node_definitions", query="animation"); open(OUT + "/nodes.json", "w").write(text)
        check(".anim.1.play_animation" in text and ".anim.1.finished" in text, "a Blueprint that was just opened offers the nodes of the widget's animation")
        call("editor_open_file", path=project + "/scene/default.level"); time.sleep(4)
        for run in range(1, int(os.environ.get("PLAYS", "5")) + 1):
            call("level_editor_play_control", action="play"); stop = time.time() + 240; shots = []
            while time.time() < stop and len(shots) < 8:   # stills are the size of the game's view; the animation takes 3.6 s
                path = f"{OUT}/play{run}-{len(shots):02}.png"; ok, _ = call("viewport_screenshot", camera="play", path=path)
                if ok and os.path.exists(path) and lit(path): shots.append(zlib.crc32(open(path, "rb").read()))
                time.sleep(.45)
            check(len(shots) == 8, f"Play {run} gives pictures"); picture(p.pid, f"{OUT}/play{run}-window.png", True)
            call("level_editor_play_control", action="stop"); time.sleep(5)
    finally: end(p); shutil.rmtree(work, ignore_errors=True)

def game(exe):
    log = open(OUT + "/game.log", "wb"); p = subprocess.Popen([exe], cwd=os.path.dirname(exe), stdout=log, stderr=log); say("game", p.pid)
    try:
        n, stop = 0, time.time() + 240
        while p.poll() is None and time.time() < stop and n < 14: time.sleep(.4 if n else 3); raw = picture(p.pid, f"{OUT}/game-{n:02}.png", True) or b""; some = raw[::4001]; n += bool(some) and sum(some) / len(some) > 90   # past the dark loading screen; alpha counts 64
        check(n == 14 and p.poll() is None, "the packaged game runs and shows its window")
    finally: end(p)

what, *rest = sys.argv[1:]; {"editor": editor, "game": game}[what](*rest)
say("problems:" if bad else "nothing went wrong that a program can see; the pictures need a look", *bad); sys.exit(bool(bad))
