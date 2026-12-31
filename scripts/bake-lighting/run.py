"""run.py <tag> <project> <level> <minutes> <step>...: inside gpu.sh, from the slot. Starts the kept editor off the desktop, does the
steps in turn, closes it. Only its own window is ever pictured (PrintWindow). Standard library only. Steps:
 cam:x,y,z,yaw,pitch | shot:name | win:name | view:n | wait:s | bake:Quality:name | cancel:Quality:fraction | move:id,x,y,z | stale:s | undo
 save | status | mem:name | play:name | set:id/class/json | call:tool/json"""
import ctypes, json, os, re, struct, subprocess, sys, threading, time, traceback, urllib.request, zlib
from ctypes import wintypes as w
J = "D:/pulsar-builds/jobs/bake-lighting"; K = os.environ.get("BAKE_KEPT", "D:/pulsar-builds/kept/bake-lighting-editor")
tag, project, level, minutes, *steps = sys.argv[1:]; PLAN = f"{J}/steps/{tag}.txt"; steps = open(PLAN).read().split() if os.path.exists(PLAN) else steps; OUT = f"{J}/results/{tag}"; os.makedirs(OUT, exist_ok=True); T0 = time.time()
DATA = os.path.join(os.environ["APPDATA"], "Pulsar", "Pulsar_Engine", "data"); assert "pulsar-builds" in os.environ["APPDATA"], "not the private home"
L = open(OUT + "/run.txt", "a", encoding="utf-8")
def say(*a): s = f"[{time.time()-T0:7.2f}] " + " ".join(map(str, a)); print(s, flush=True); L.write(s + "\n"); L.flush()
class Mcp:
    def __init__(s, url, token): s.url, s.token, s.n = url, token, 0
    def __call__(s, name, timeout=300, **args):
        s.n += 1; b = json.dumps({"jsonrpc": "2.0", "id": s.n, "method": "tools/call", "params": {"name": name, "arguments": args}}).encode()
        r = urllib.request.Request(s.url, b, {"Authorization": "Bearer " + s.token, "Content-Type": "application/json", "Accept": "application/json"})
        with urllib.request.urlopen(r, timeout=timeout) as f: d = json.loads(f.read())
        if "error" in d: raise RuntimeError(f"{name}: {d['error']}")
        r = d["result"]; t = "\n".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        if r.get("isError"): raise RuntimeError(f"{name}: {t[:1500]}")
        if r.get("structuredContent") is not None: return r["structuredContent"]
        try: return json.loads(t)
        except Exception: return {"text": t}
u, g = ctypes.WinDLL("user32"), ctypes.WinDLL("gdi32"); ctypes.WinDLL("shcore").SetProcessDpiAwareness(2); vp = ctypes.c_void_p
for f in (u.GetWindowDC, g.CreateCompatibleDC, g.CreateCompatibleBitmap, g.SelectObject): f.restype = vp
g.CreateCompatibleDC.argtypes = [vp]; g.CreateCompatibleBitmap.argtypes = [vp, ctypes.c_int, ctypes.c_int]; g.SelectObject.argtypes = [vp, vp]
u.PrintWindow.argtypes = [w.HWND, vp, w.UINT]; u.GetWindowDC.argtypes = [w.HWND]; u.ReleaseDC.argtypes = [w.HWND, vp]
g.GetDIBits.argtypes = [vp, vp, w.UINT, w.UINT, vp, vp, w.UINT]; g.DeleteObject.argtypes = g.DeleteDC.argtypes = [vp]
def windows(pid):
    r = []
    @ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def each(h, _):
        q = w.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(q))
        if q.value == pid and u.IsWindowVisible(h):
            c = w.RECT(); u.GetWindowRect(h, ctypes.byref(c)); r.append((h, c.right - c.left, c.bottom - c.top))
        return True
    u.EnumWindows(each, 0); return max(r, key=lambda x: x[1] * x[2]) if r else None
def win(pid, path):
    h, W, H = windows(pid); dc = u.GetWindowDC(h); m = g.CreateCompatibleDC(dc); b = g.CreateCompatibleBitmap(dc, W, H); g.SelectObject(m, b); u.PrintWindow(h, m, 2)
    buf = ctypes.create_string_buffer(W * H * 4); g.GetDIBits(m, b, 0, H, buf, struct.pack("<IiiHHIIiiII", 40, W, -H, 1, 32, 0, 0, 0, 0, 0, 0), 0); g.DeleteDC(m); g.DeleteObject(b); u.ReleaseDC(h, dc)
    a = bytearray(buf.raw); rgb = bytearray(W * H * 3); rgb[0::3], rgb[1::3], rgb[2::3] = a[2::4], a[1::4], a[0::4]
    rows = b"".join(b"\0" + bytes(rgb[y * W * 3:(y + 1) * W * 3]) for y in range(H)); c = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + c(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + c(b"IDAT", zlib.compress(rows, 5)) + c(b"IEND", b"")); return W, H
def memory():
    o = subprocess.run(["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"], capture_output=True, text=True).stdout.strip(); return int(o or 0)
def fps(m, ms=1000):
    p = m("show_performance", window_ms=ms); rows = [r for r in p.get("runtimes", []) if r.get("fps")]
    return [(r.get("label"), round(r["fps"], 1), r.get("frame_ms") and round(r["frame_ms"], 2), r.get("gpu_ms") and round(r["gpu_ms"], 2)) for r in rows]
def bake(m, quality, stop_at=None):
    """follows a bake: seconds, frame rates, how long the editor takes to answer, memory"""
    lat, rates, mem, peak = [], [], [memory()], None; t = time.time(); say("BAKE", quality, "->", json.dumps(m("level_editor_bake_lighting", quality=quality))); stages = {}; asked = False
    while True:
        a = time.time(); s = m("level_editor_lighting_status"); lat.append(time.time() - a); stages.setdefault(s.get("stage") or "-", round(a - t, 2))
        if not s["is_baking"]: break
        if stop_at is not None and not asked and (s["progress"] or 0) >= stop_at and s.get("stage") not in ("Loading",): asked = True; say("CANCEL at", s["progress"], json.dumps(m("level_editor_cancel_lighting_bake")))
        a = time.time(); m("level_editor_query_scene"); lat.append(time.time() - a)
        try: rates.append(fps(m, 500))
        except Exception as e: say("no rates", str(e)[:150])
        mem.append(memory()); time.sleep(.3)
        if time.time() - t > 480: say("STILL BAKING after 480 s: cancelled", m("level_editor_cancel_lighting_bake")); break
    took = time.time() - t; lat.sort(); say("BAKE ENDED", quality, f"{took:.1f} s; first seen at", stages, "answers: median %.0f ms, worst %.0f ms" % (lat[len(lat)//2] * 1e3, lat[-1] * 1e3))
    names = {}
    for r in rates:
        for n, f, ft, gp in r: names.setdefault(n, []).append(f)
    say("frame rates while it baked (lowest/median/highest, samples):", {n: (min(v), sorted(v)[len(v)//2], max(v), len(v)) for n, v in names.items()}); say("card memory MiB before/highest/after:", mem[0], max(mem), memory()); say("STATUS", json.dumps(s)); return s
def play(m, pid, name):
    say("PLAY", m("level_editor_play_control", action="play")); t = time.time()
    while time.time() - t < 420:
        q = m("level_editor_query_scene")["play"]
        if q["running"] or q["last_error"]: break
        time.sleep(1)
    say("play", q, f"{time.time()-t:.0f} s"); time.sleep(12)
    if q["running"]:
        for i in range(3):
            try: say("SHOT", m("viewport_screenshot", camera="play", path=f"{OUT}/{name}.png")); break
            except Exception as e: say("no game picture", str(e)[:300]); time.sleep(5)
        win(pid, f"{OUT}/{name}-window.png")
    m("level_editor_play_control", action="stop"); time.sleep(3)
def do(m, pid, s):
    k, _, a = s.partition(":")
    if k == "cam": m("level_editor_set_camera", **dict(zip(("x", "y", "z", "yaw", "pitch"), map(float, a.split(","))))); time.sleep(1)
    elif k == "shot": say("SHOT", a, {x: y for x, y in m("viewport_screenshot", path=f"{OUT}/{a}.png", width=1600, height=900).items() if x in ("width", "height", "milliseconds")})
    elif k == "win": say("WINDOW", a, win(pid, f"{OUT}/{a}-window.png"))
    elif k == "view": say(m("level_editor_set_debug_view", mode=int(a))); time.sleep(1)
    elif k == "wait": time.sleep(float(a))
    elif k == "bake": q, n = a.split(":"); bake(m, q); time.sleep(8); do(m, pid, "shot:" + n); do(m, pid, "win:" + n)
    elif k == "cancel": q, f = a.split(":"); bake(m, q, float(f))
    elif k == "move": i, *p = a.split(","); say("MOVE", m("level_editor_set_transform", id=i, position=list(map(float, p))))
    elif k == "stale":
        t = time.time()
        while time.time() - t < float(a) and not (st := m("level_editor_lighting_status"))["is_out_of_date"]: time.sleep(.2)
        say("OUT OF DATE" if st["is_out_of_date"] else "NOT OUT OF DATE", f"after {time.time()-t:.1f} s", json.dumps(st))
    elif k == "undo": say("UNDO", m("level_editor_undo"))
    elif k == "save": say("SAVE", m("level_editor_save_scene"))
    elif k == "status": say("STATUS", json.dumps(m("level_editor_lighting_status")), "rates", fps(m))
    elif k == "mem": say("CARD MEMORY", a, memory(), "MiB")
    elif k == "play": play(m, pid, a)
    elif k == "call": n, _, j = a.partition("/"); r = json.dumps(m(n, **json.loads(j or "{}"))); say(n, r[:6000]); open(f"{OUT}/{n}.json", "w").write(r)
    else: raise SystemExit("no such step " + s)
env = dict(os.environ, PULSAR_MCP="1", PULSAR_MCP_PORT="47832", PULSAR_OFFSCREEN_WINDOWS="1", PULSAR_VIEWPORT_AMBIENT_FPS="0"); env["PATH"] = os.path.normpath(K) + ";" + env["PATH"]
say("card memory before the editor", memory(), "MiB"); out = open(OUT + "/editor.out", "ab"); end = T0 + 60 * float(minutes)
p = subprocess.Popen([K + "/pulsar_engine.exe", "--skip-compatibility-notice", "--project-path", project, "--level", level], stdout=out, stderr=out, env=env, cwd=os.getcwd()); say("editor", p.pid)
def guard():
    while p.poll() is None and time.time() < end: time.sleep(1)
    if p.poll() is None: say("TIME IS UP, ending the editor"); p.kill()
threading.Thread(target=guard, daemon=True).start()
try:
    f = os.path.join(DATA, "mcp", f"endpoint-{p.pid}.json"); m = None; until = time.time() + 180
    while time.time() < until and p.poll() is None and not m:
        try: e = json.load(open(f, encoding="utf-8")); m = Mcp(e["url"], e["token"])
        except Exception: time.sleep(.3)
    if not m: raise SystemExit("no MCP address")
    while time.time() < until and p.poll() is None:
        try: m("level_editor_get_camera"); break
        except Exception as e: last = str(e)[:200]; time.sleep(1)
    else: raise SystemExit("level not open: " + last)
    say("level open"); m("level_editor_set_keep_rendering", keep=True); say(json.dumps(m("level_editor_query_scene"))); time.sleep(10)
    for s in steps:
        say("--", s)
        try: do(m, p.pid, s)
        except Exception as e:
            say("STEP FAILED", s, str(e)[:1500]); traceback.print_exc()
            if p.poll() is not None: break
finally:
    if p.poll() is None:
        subprocess.run(["taskkill", "/PID", str(p.pid)], capture_output=True)
        try: p.wait(20)
        except subprocess.TimeoutExpired: p.kill(); p.wait(15); say("had to be ended by force")
    say("editor closed", p.returncode)
    try:
        lg = os.path.join(DATA, "logs"); n = sorted(os.listdir(lg))[-1]; e = open(os.path.join(lg, n, "engine.log"), encoding="utf-8", errors="replace").read(); open(OUT + "/engine.log", "w", encoding="utf-8").write(e)
        bad = [x for x in e.splitlines() if re.search(r"\b(ERROR|WARN)\b|panick", x)]; say(len(bad), "warnings and errors in the log"); [say("  ", x[:300]) for x in dict.fromkeys(bad[:40])]
    except Exception as x: say("no log", x)
