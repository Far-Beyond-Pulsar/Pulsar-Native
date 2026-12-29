"""Throwaway (packages-grids). ed.py ships | hold <project> <minutes>   (inside gpu.sh)
   ed.py call <tool> [json] | win <png> | click <x> <y> | wheel <x> <y> <notches> | end   (beside a held editor)"""
import base64, glob, json, os, shutil, subprocess, sys, threading, time, traceback, urllib.request
J = "D:/pulsar-builds/jobs/packages-grids"; OUT = "D:/pulsar-builds/logs/packages-grids"; SHOTS = J + "/shots"
HOME = "D:/pulsar-builds/home-8/AppData/Roaming"; DATA = HOME + "/Pulsar/Pulsar_Engine/data"
REL = "D:/pulsar-builds/kept/packages-grids-" + os.environ.get("PG_EDITOR", "editor"); EXE = REL + "/pulsar_engine.exe"; HELD = J + "/held.json"; END = J + "/end"
T0 = time.time()
def say(*a): print(f"[{time.time()-T0:6.1f}]", *a, flush=True)

class Mcp:
    def __init__(s, url, token): s.url, s.token, s.n, s.lock = url, token, 0, threading.Lock()
    def rpc(s, method, params, timeout=180):
        with s.lock: s.n += 1; n = s.n
        body = json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params}).encode()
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
def window_grab(pid, only=None):
    """The editor's real window as it is on screen (PrintWindow): width, height, BGRA bytes, whether it worked; None without a window."""
    import ctypes, struct, zlib
    from ctypes import wintypes as w
    u, g = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32")
    try: ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
    except OSError: pass
    for f in (u.GetWindowDC, g.CreateCompatibleDC, g.CreateCompatibleBitmap, g.SelectObject): f.restype = ctypes.c_void_p
    g.CreateCompatibleDC.argtypes = [ctypes.c_void_p]; g.CreateCompatibleBitmap.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int]
    g.SelectObject.argtypes = [ctypes.c_void_p] * 2; u.PrintWindow.argtypes = [w.HWND, ctypes.c_void_p, w.UINT]; u.GetWindowDC.argtypes = [w.HWND]
    g.GetDIBits.argtypes = [ctypes.c_void_p, ctypes.c_void_p, w.UINT, w.UINT, ctypes.c_void_p, ctypes.c_void_p, w.UINT]
    best = [0, None]
    @ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def each(h, _):
        q = w.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(q)); r = w.RECT(); u.GetWindowRect(h, ctypes.byref(r))
        a = (r.right - r.left) * (r.bottom - r.top)
        if q.value == pid and u.IsWindowVisible(h) and a > best[0] and only in (None, h): best[:] = [a, h, r.right - r.left, r.bottom - r.top]
        return True
    u.EnumWindows(each, 0)
    if not best[1]: return None
    _, h, W, H = best; dc = u.GetWindowDC(h); mdc = g.CreateCompatibleDC(dc); bmp = g.CreateCompatibleBitmap(dc, W, H); g.SelectObject(mdc, bmp)
    ok = u.PrintWindow(h, mdc, 2); buf = ctypes.create_string_buffer(W * H * 4)
    g.GetDIBits(mdc, bmp, 0, H, buf, struct.pack("<IiiHHIIiiII", 40, W, -H, 1, 32, 0, 0, 0, 0, 0, 0), 0)
    g.DeleteObject.argtypes = g.DeleteDC.argtypes = [ctypes.c_void_p]; u.ReleaseDC.argtypes = [w.HWND, ctypes.c_void_p]
    g.DeleteDC(mdc); g.DeleteObject(bmp); u.ReleaseDC(h, dc); return W, H, buf.raw, ok

def window_shot(pid, path, only=None):
    """That picture as a PNG, so the live viewport can be compared with viewport_screenshot."""
    import struct, zlib
    got = window_grab(pid, only)
    if not got: return "no window"
    W, H, raw, ok = got
    b = bytearray(raw); rgb = bytearray(W * H * 3); rgb[0::3], rgb[1::3], rgb[2::3] = b[2::4], b[1::4], b[0::4]
    rows = b"".join(b"\0" + bytes(rgb[y * W * 3:(y + 1) * W * 3]) for y in range(H))
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    with open(path, "wb") as f: f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows, 6)) + chunk(b"IEND", b""))
    return f"{W}x{H} ok={ok}"
def windows_of(pid):
    """The editor's visible windows: handle, title, size."""
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32"); out = []
    @ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def each(h, _):
        q = w.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(q))
        if q.value == pid and u.IsWindowVisible(h):
            t = ctypes.create_unicode_buffer(200); u.GetWindowTextW(h, t, 200); r = w.RECT(); u.GetWindowRect(h, ctypes.byref(r)); out.append((h, t.value, r.right - r.left, r.bottom - r.top))
        return True
    u.EnumWindows(each, 0); return out

def post_click(h, x, y):
    """A click sent as messages to that one window of my own editor (x, y as in its picture); the real mouse is not touched."""
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32"); r, p = w.RECT(), w.POINT(0, 0); u.GetWindowRect(h, ctypes.byref(r)); u.ClientToScreen(h, ctypes.byref(p))
    u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]; at = ((y - p.y + r.top) << 16) | (x - p.x + r.left)
    for msg, wp, wait in ((0x200, 0, .3), (0x201, 1, .1), (0x202, 0, .5)): u.PostMessageW(h, msg, wp, at); time.sleep(wait)

def wheel(h, x, y, n):
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32"); r = w.RECT(); u.GetWindowRect(h, ctypes.byref(r)); u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
    post_move(h, x, y); at = ((y + r.top) & 0xffff) << 16 | ((x + r.left) & 0xffff)
    for _ in range(abs(n)): u.PostMessageW(h, 0x20A, ((120 if n > 0 else -120) & 0xffff) << 16, at); time.sleep(.05)
def post_move(h, x, y):
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32"); r, p = w.RECT(), w.POINT(0, 0); u.GetWindowRect(h, ctypes.byref(r)); u.ClientToScreen(h, ctypes.byref(p))
    u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]; u.PostMessageW(h, 0x200, 0, ((y - p.y + r.top) << 16) | (x - p.x + r.left)); time.sleep(.3)

class Editor:
    def __init__(s, project, tag):
        s.tag = tag; libs = subprocess.run(["rustc", "--print", "target-libdir"], capture_output=True, text=True).stdout.strip()
        env = dict(os.environ, PULSAR_BACKGROUND_WINDOWS="1", PULSAR_MCP="1", PULSAR_MCP_PORT="47988", HELIO_SHADER_HOT_RELOAD="0", PULSAR_SDK="D:/pulsar-builds/slots/8"); env["PATH"] = REL + ";" + libs + ";" + env["PATH"]
        if tag == "talk-build": env["CARGO_TARGET_DIR"] = r"D:\pulsar-builds\target-8\game"
        assert "home-8" in env["APPDATA"], "not the private home"
        s.out = open(f"{OUT}/{tag}.out", "wb"); s.p = subprocess.Popen([EXE, "--skip-compatibility-notice", "--project-path", project], stdout=s.out, stderr=s.out, env=env); say("editor pid", s.p.pid)
        f = f"{DATA}/mcp/endpoint-{s.p.pid}.json"; end = time.time() + 180
        while not os.path.exists(f):
            if s.p.poll() is not None: raise RuntimeError(f"the editor ended by itself, {s.p.returncode}")
            if time.time() > end: raise RuntimeError("no MCP address")
            time.sleep(.5)
        time.sleep(.5); ep = json.load(open(f)); s.m = Mcp(ep["url"], ep["token"]); json.dump({"pid": s.p.pid, **ep}, open(HELD, "w")); say("MCP up")
    def close(s):
        if s.p.poll() is None:
            subprocess.run(["taskkill", "/PID", str(s.p.pid)], capture_output=True)
            try: s.p.wait(20)
            except subprocess.TimeoutExpired: subprocess.run(["taskkill", "/F", "/PID", str(s.p.pid)], capture_output=True); say("had to be ended by force")
        say("editor closed", s.p.poll()); logs = sorted(glob.glob(DATA + "/logs/*"), key=os.path.getmtime)
        if logs: shutil.copytree(logs[-1], f"{OUT}/{s.tag}-log", dirs_exist_ok=True)
        if os.path.exists(HELD): os.remove(HELD)

def tryit(what, f):
    try: return f()
    except Exception as e: say(what, "FAILED", str(e)[:400])

def ships():
    P = "D:/pulsar-builds/projects/packages-grids-ships"; e = Editor(P, "ships")
    try:
        m = e.m; time.sleep(8)
        for level, at in (("b_rover", (1, 2, 3, 6, 12)), ("c_two_ships", (1, 5, 15)), ("a_dock", (1, 4, 8))):
            tryit(level, lambda: one_ship(e, m, P, level, at))
            if e.p.poll() is not None: say("the editor ended", e.p.returncode); break
    finally: e.close()

def one_ship(e, m, P, level, at):
    say("==", level); tryit("open", lambda: m.call("editor_open_file", path=f"scene/{level}.level")); time.sleep(6)
    F = None
    for f in (P + "\\scene/" + level + ".level", P + "/scene/" + level + ".level", f"scene/{level}.level"):
        q = tryit("path", lambda: m.call("level_editor_query_scene", file_path=f))
        if q: F = f; break
    say("scene", F, str(q)[:500])
    tryit("keep", lambda: m.call("level_editor_set_keep_rendering", keep=True, file_path=F))
    tryit("edit shot", lambda: m.call("viewport_screenshot", path=f"{SHOTS}/{level}-edit.png", width=1600, height=900, viewport=F, timeout_seconds=60))
    if level == "b_rover": time.sleep(25)
    size = os.path.getsize(f"{OUT}/ships.out"); say("play", tryit("play", lambda: m.call("level_editor_play_control", action="play", file_path=F)))
    t = time.time(); on = None
    while time.time() - t < 90:
        p = m.call("level_editor_query_scene", file_path=F).get("play", {})
        if p.get("last_error"): say("PLAY FAILED", p["last_error"]); break
        if p.get("running"): on = time.time(); say("running after", round(on - t, 1)); break
        time.sleep(.1)
    if on:
        for s in at:
            time.sleep(max(0, on + s - time.time()))
            tryit("play shot", lambda: m.call("viewport_screenshot", camera="play", viewport=F, path=f"{SHOTS}/{level}-{s:02d}s.png", timeout_seconds=20))
        say("window", window_shot(e.p.pid, f"{SHOTS}/{level}-window.png"))
    tryit("stop", lambda: m.call("level_editor_play_control", action="stop", file_path=F)); time.sleep(3)
    with open(f"{OUT}/ships.out", "rb") as f: f.seek(size); d = f.read(); open(f"{OUT}/ships-{level}.txt", "wb").write(d)
    say("lines", d.count(b"PROBE|"), d.count(b"GRID|"))
    json.dump(tryit("problems", lambda: m.call("problems_list")), open(f"{OUT}/ships-{level}-problems.json", "w"), indent=1)

def hold(project, minutes):
    if os.path.exists(END): os.remove(END)
    if not os.path.exists(OUT + "/ships-a_dock.txt"): tryit("ships", ships)
    minutes = min(float(minutes), (960 - (time.time() - T0)) / 60)
    e = Editor(project, sys.argv[4] if len(sys.argv) > 4 else "held")
    try:
        end = time.time() + 60 * float(minutes)
        while time.time() < end and not os.path.exists(END) and e.p.poll() is None: time.sleep(.5)
        say("ending", "asked" if os.path.exists(END) else "time is up or the editor ended")
    finally: e.close()

def review():
    """Ships on this editor, then the package's review: what it lists now, and whether the earlier permission still holds."""
    P = "D:/pulsar-builds/projects/packages-grids-talk"; tryit("ships", ships); lock = open(P + "/Pulsar.lock").read()
    e = Editor(P, "talk-review-2"); pid = e.p.pid
    try:
        time.sleep(12); json.dump(tryit("problems", lambda: e.m.call("problems_list")), open(f"{OUT}/talk-review-2-problems.json", "w"), indent=1)
        big = lambda: max(windows_of(pid), key=lambda x: x[2] * x[3])[0]; ext = lambda: min([x for x in windows_of(pid) if x[2] > 300], key=lambda x: x[2] * x[3])[0]
        post_click(big(), 414, 884); time.sleep(4); say(window_shot(pid, f"{SHOTS}/review-2-window.png", ext()))
        post_click(ext(), 180, 305); time.sleep(2); say(window_shot(pid, f"{SHOTS}/review-2-package.png", ext()))
        post_click(ext(), 454, 545); time.sleep(12); say(window_shot(pid, f"{SHOTS}/review-2-list.png", ext()))
        say("Pulsar.lock", "unchanged" if open(P + "/Pulsar.lock").read() == lock else "changed by opening or reviewing")
    except Exception: traceback.print_exc()
    finally: e.close()

def white(pid, h):
    """The y of the white button on the left of a window, below its head."""
    w, hh, d = window_grab(pid, h)[:3]; run = 0
    for y in range(200, hh):
        p = (y * w + 27) * 4; on = min(d[p:p + 3]) > 240; run = run + 1 if on else 0
        if run == 14: return y - 2

def look():
    """The Extensions window stays open and untouched while `pulsar allow` runs beside it on a project that now resolves another crate."""
    P = "D:/pulsar-builds/projects/packages-grids-talk"; c = P + "/scripts/gameplay/Cargo.toml"; plain = open(J + "/work/gameplay-Cargo.toml.before").read(); G = P + "/.pulsar/build/generated.json"
    e = Editor(P, "talk-look"); pid = e.p.pid; m = e.m
    ext = lambda: min([x for x in windows_of(pid) if x[2] > 300], key=lambda x: x[2] * x[3])[0]
    big = lambda: max(windows_of(pid), key=lambda x: x[2] * x[3])[0]
    pic = lambda name, h: say("picture", name, tryit(name, lambda: window_shot(pid, f"{SHOTS}/look-{name}.png", h)))
    when = lambda: {f: time.strftime("%T", time.localtime(os.path.getmtime(p))) for f, p in (("generated.json", G), ("Pulsar.lock", P + "/Pulsar.lock")) if os.path.exists(p)}
    def problems(tag):
        d = tryit("problems", lambda: m.call("problems_list")) or {}; json.dump(d, open(f"{OUT}/look-{tag}-problems.json", "w"), indent=1)
        say("PROBLEMS", tag, [(f["source"], f["severity"], f["title"][:200]) for f in d.get("findings", []) if f["source"] in ("Packages", "Plugins")])
    def watch(tag, seconds):
        """Picture the untouched window until it changes."""
        t = time.time()
        while time.time() - t < seconds:
            now = window_grab(pid, ext())[2]
            if now != watch.last: watch.last = now; time.sleep(.7); watch.last = window_grab(pid, ext())[2]; say("the open window changed after", round(time.time() - t, 1), "s"); pic(tag, ext()); return True
            time.sleep(.3)
        say("the open window did not change in", seconds, "s"); pic(tag, ext()); return False
    libs = subprocess.run(["rustc", "--print", "target-libdir"], capture_output=True, text=True).stdout.strip()
    env = dict(os.environ, PULSAR_SDK="D:/pulsar-builds/slots/8"); env["PATH"] = "D:/pulsar-builds/target-8/release;" + libs + ";" + env["PATH"]
    in_game = lambda: "acme.talk" in open(P + "/.pulsar/build/game/Cargo.toml").read()
    def truth(tag):
        """What the files say: in the generated game, crates in Pulsar.lock, a permission on this computer."""
        ver = [l for l in open(P + "/Pulsar.lock").read().splitlines() if l.startswith("sha256")][0].split('"')[1]
        allowed = json.load(open(DATA + "/package_code_trust.json"))["allowed"]; L = "crates" in open(P + "/Pulsar.lock").read()
        t = (in_game(), L, any("humantime" in str(a["crates"]) and len(a["crates"]) < 5 for a in allowed)); say("FILES", tag, "in the game:", t[0], "| crates in Pulsar.lock:", t[1], "| permission stored:", t[2], [[c[:16] for c in a["crates"]] for a in allowed if len(a["crates"]) < 5]); return t
    def button():
        """The y of Review native code: the first grey button at the left of the details."""
        w, h, d = window_grab(pid, ext())[:3]; run = 0
        for y in range(240, h - 30):
            v = d[(y * w + 387) * 4]; run = run + 1 if 18 < v < 80 else 0
            if run == 16: return y - 4
    def count():
        """Issue 2789: what blocks the UI thread while each kind of editor opens, in Play and on Save."""
        if time.time() - T0 > 470: say("COUNT not started: no time"); return
        def found(after):
            d = tryit("tasks", lambda: m.call("tasks_list", title="Blocking call", limit=500)) or {}
            say("COUNT after", after, "|", len(d.get("tasks", [])), "report(s)", json.dumps(d)[:1500])
        found("steps 1 to 5"); post_click(ext(), 1122, 18); time.sleep(1)
        for kind, f in (("material", "assets/count/Marble.material"), ("widget", "assets/count/HealthBar.widget"), ("class with a Blueprint", "assets/count/HelloWorld.class"), ("mesh", "assets/meshes/cathedral/bronze.mesh")):
            say("ACTION open", kind); tryit("open", lambda: say(str(m.call("editor_open_file", path=f))[:200])); time.sleep(8); pic("count-" + kind.split()[0], big()); found("open " + kind)
        m.call("editor_open_file", path="scene/default.level"); time.sleep(3); found("back to the level")
        F = P + "/scene/default.level"; before = os.path.getmtime(F)
        say("ACTION Play, the button"); post_click(big(), 154, 52); time.sleep(20); pic("count-play", big()); found("Play")
        say("ACTION Stop, the button"); post_click(big(), 540, 52); time.sleep(5); pic("count-stop", big()); found("Stop")
        say("ACTION Save, the button"); post_click(big(), 1554, 127); time.sleep(5); pic("count-save", big()); say("level file written:", os.path.getmtime(F) != before); found("Save")
    def run(*a):
        t = time.time(); r = subprocess.run(a, capture_output=True, text=True, encoding="utf8", errors="replace", env=env, stdin=subprocess.DEVNULL, timeout=240); say("RAN", os.path.basename(a[0]), *a[1:], "exit", r.returncode, "in", round(time.time() - t, 1), "s", when()); print((r.stdout + r.stderr)[-3000:])
    try:
        time.sleep(12); problems("start"); say(when())
        post_click(big(), 414, 884); time.sleep(4)
        for y in (311, 262): post_click(ext(), 180, y); time.sleep(1.5)
        time.sleep(3); pic("1-before", ext()); truth("1 allowed"); say("review button at", button()); watch.last = window_grab(pid, ext())[2]
        watch("1b-untouched", 6)  # does it change by itself, with nothing done?
        open(c, "w", newline="\n").write(plain.rstrip() + '\nhumantime = "=2.2.0"\n'); say("the project's own crate now needs humantime =2.2.0")
        run("D:/pulsar-builds/target-8/release/pulsar.exe", "allow", "acme.talk", "--project", P)
        ok = watch("2-after-allow", 15); time.sleep(3); pic("2b-after-allow", ext()); problems("after-allow")
        if not ok:
            say("the sync by itself, as a build does it"); run("D:/pulsar-builds/target-8/release/examples/packages_grids.exe", "sync", "D:/pulsar-builds/slots/8", P); watch("3-after-sync", 15); problems("after-sync")
        good = truth("2 left out") == (False, True, True)
        def allow(tag):
            y = button(); say("review button at", y)
            if y: post_click(ext(), 454, y)
            for _ in range(60):
                time.sleep(1); w = white(pid, ext())
                if w: break
            time.sleep(1); pic(tag + "-review", ext()); say("Allow button at", w)
            if w: post_click(ext(), 81, w)
            for _ in range(60):
                time.sleep(1)
                if in_game(): break
            time.sleep(4); pic(tag + "-allowed", ext()); problems(tag); return truth(tag)[0]
        ok = allow("3-allow"); pic("3b-main", big())
        if ok:
            y = button(); say("take back beside", y)
            if y: post_click(ext(), 612, y)
            for n in range(12): time.sleep(.5); 
            pic("4-taken-back", ext()); t = truth("4 taken back"); problems("4-taken-back"); time.sleep(5); pic("4b-taken-back", ext())
            say("still offered to build for the editor:", json.dumps(tryit("status", lambda: [f for f in (m.call("problems_list") or {}).get("findings", []) if "talk" in json.dumps(f)]))[:900])
            ok = not t[0] and allow("5-again")
        if ok: count()
        if not ok:
            say("a step is open: waiting for my clicks"); f = J + "/cmd.txt"; open(f, "w").close(); done = 0
            while time.time() - T0 < 570:
                L = open(f).read().splitlines()
                for l in L[done:]:
                    a = l.split(); say("CMD", l)
                    if a[0] == "end": return
                    if a[0] == "click": post_click(ext(), int(a[1]), int(a[2]))
                    if a[0] == "pic": pic(a[1], ext())
                    if a[0] == "truth": truth("asked"); problems("asked")
                    if a[0] == "count": count()
                done = len(L); time.sleep(.3)
    except Exception: traceback.print_exc()
    finally: e.close()

def builds():
    left = lambda: int(os.environ["PG_START"]) + 1140 - time.time()
    say("seconds left", round(left()))
    if left() < 480: say("not started: the wait for the graphics card used up the session"); return
    P = "D:/pulsar-builds/projects/packages-grids-talk"; e = Editor(P, "talk-build"); pid = e.p.pid; m = e.m
    ext = lambda: min([x for x in windows_of(pid) if x[2] > 300], key=lambda x: x[2] * x[3])[0]
    main = lambda: max(windows_of(pid), key=lambda x: x[2] * x[3])[0]
    pic = lambda name, h: say("picture", name, tryit(name, lambda: window_shot(pid, f"{SHOTS}/{name}.png", h)))
    def problems(tag):
        d = tryit("problems", lambda: m.call("problems_list")) or {}
        json.dump(d, open(f"{OUT}/talk-build-{tag}-problems.json", "w"), indent=1)
        say("PROBLEMS", tag, json.dumps([(f["severity"], f["title"], f["detail"][:300]) for f in d.get("findings", []) if f["source"] != "Editor tasks"]))
    def build(tag):
        say("START", tag, m.call("build_start", configuration="Build", run=False)); t = time.time(); time.sleep(2)
        while time.time() - t < 420 and left() > 60:
            s = m.call("build_status")
            if not s.get("build_running") and (s.get("last_build") or {}).get("outcome") != "running": break
            time.sleep(1)
        say("BUILD", tag, round(time.time() - t), "s", json.dumps(s)[:1500])
        o = m.call("build_output", which="build", tail=5000); json.dump(o, open(f"{OUT}/talk-build-{tag}-output.json", "w"), indent=1)
        L = (o if isinstance(o, str) else o.get("text") or "\n".join(map(str, o.get("lines", [])))).splitlines()
        say("first lines"); [print("   ", x[:300]) for x in L[:12]]; say("last lines"); [print("   ", x[:400]) for x in L[-14:]]
    try:
        time.sleep(12); problems("start"); post_click(main(), 414, 884); time.sleep(4); post_click(ext(), 180, 262); time.sleep(2); pic("review-3-package", ext())
        post_click(ext(), 454, 502); time.sleep(12); pic("review-3-list", ext()); post_click(ext(), 1122, 18); time.sleep(2); say("windows", windows_of(pid))
        tryit("build 1", lambda: build("plugin")); pic("build-1-window", main()); problems("plugin")
        post_click(main(), 414, 884); time.sleep(3); pic("build-1-extensions", ext())
        c = P + "/scripts/gameplay/Cargo.toml"; s = open(c).read(); open(c, "w", newline="\n").write(s.rstrip() + '\nhumantime = "=2.2.0"\n'); say("the project's own crate now needs humantime =2.2.0")
        time.sleep(3); post_click(ext(), 1027, 18); time.sleep(15); problems("changed"); pic("build-2-extensions-before", ext())
        tryit("build 2", lambda: build("changed")); pic("build-2-window", main()); time.sleep(3); problems("changed-built"); pic("build-2-extensions", ext())
        post_click(ext(), 1049, 122); time.sleep(10); pic("build-2-review", ext())
    except Exception: traceback.print_exc()
    finally:
        if (tryit("status", lambda: m.call("build_status")) or {}).get("build_running"): say("stopping a build", tryit("stop", lambda: m.call("build_stop"))); time.sleep(5)
        e.close()

a = sys.argv[1:]
if a[0] == "builds": builds()
elif a[0] == "review": review()
elif a[0] == "look": look()
elif a[0] == "ships": ships()
elif a[0] == "hold": hold(a[1], a[2])
elif a[0] == "end": open(END, "w").close()
else:
    held = json.load(open(HELD)); m = Mcp(held["url"], held["token"]); main = (max if os.environ.get("W") != "2" else min)([x for x in windows_of(held["pid"]) if x[2] > 300], key=lambda x: x[2] * x[3])
    if a[0] == "call": print(json.dumps(m.call(a[1], **(json.loads(a[2]) if len(a) > 2 else {})), indent=1)[:12000])
    elif a[0] == "win": print(windows_of(held["pid"]), window_shot(held["pid"], a[1], main[0]))
    elif a[0] == "click": post_click(main[0], int(a[1]), int(a[2]))
    elif a[0] == "wheel": wheel(main[0], *map(int, a[1:4]))
