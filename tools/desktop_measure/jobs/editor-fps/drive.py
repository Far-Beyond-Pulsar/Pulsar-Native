"""Starts the editor on the job's copy of voxel_planet, measures through its MCP server, closes it. Standard library only."""
import base64, glob, json, os, re, subprocess, sys, threading, time, traceback, urllib.request, statistics as st

J = r"D:\pulsar-builds\jobs\editor-fps"
EXE = os.environ.get("JOB_EXE", r"D:\pulsar-builds\target-8\release\pulsar_engine.exe")
PROJECT = os.environ.get("JOB_PROJECT", "D:/pulsar-builds/jobs/editor-fps/project")
DATA = os.path.join(os.environ["APPDATA"], "Pulsar", "Pulsar_Engine", "data")
RAW = os.path.join(J, "raw"); SHOTS = os.path.join(J, "shots")
Y, YAW = 6371631.0, -3.052
POSES = {"A": (0, 0, -0.07), "B": (0, 20, -0.3), "C": (0, 150, -0.4), "D": (0, 1500, -0.5), "E": (0, 20000, -0.7)}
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

def save(name, data):
    with open(os.path.join(RAW, name), "w", encoding="utf-8") as f: json.dump(data, f, indent=1)

def viewport(p):
    rows = [r for r in p["runtimes"] if r.get("fps")]
    return max(rows, key=lambda r: (r["output_width"] or 0) * (r["output_height"] or 0)) if rows else None

def live_passes(P, label):
    """The middle of each GPU pass over the readings `P`, of the view that draws: two level views can bear the same label (the level the project opened first stays in the list, with its last times), so each name's 1st, 2nd... row is a set of its own and the set whose times change is the one that draws."""
    sets = {}
    for p in P:
        n = {}
        for x in p["passes"]:
            if x["runtime"] == label: i = n[x["pass"]] = n.get(x["pass"], -1) + 1; sets.setdefault(i, {}).setdefault(x["pass"], []).append(x["gpu_ms"] or 0)
    moved = {i: sum(len(set(v)) > 1 for v in s.values()) for i, s in sets.items()}; best = max(moved, key=moved.get) if moved else None
    own = dict(sets.get(best, {})); once = {k: v for k, v in sets.get(0, {}).items() if k not in sets.get(1, {}) and k not in own}; own.update(once) # a name with one row only belongs to one of the views, nobody says which: kept, and noted when it never changed
    return {"passes": {k: round(st.median(v), 3) for k, v in own.items()}, "views": {str(i): [len(s), moved[i]] for i, s in sets.items()}, "maybe_old": sorted(k for k, v in once.items() if len(set(v)) == 1 and v[0] >= .02)}

def perf(m, ms): return m.call("show_performance", window_ms=ms)

def pose(m, k, dx=0.0):
    x, dy, pitch = POSES[k]; m.call("level_editor_set_camera", x=float(x + dx), y=Y + dy, z=0.0, yaw=YAW, pitch=pitch)

def settle(m, least=20, most=60, ms=1000):
    """Until fps and GPU time of the last 6 one-second readings stay within 6% of their middle."""
    t, seen = time.time(), []
    while True:
        p = perf(m, ms); r = viewport(p)
        if not r and len(seen) > 9 and not any(seen[-10:]): raise RuntimeError("no viewport draws any more: " + str([(x["id"], x["label"], x["state"]) for x in p["runtimes"]]))
        seen.append(r and (r["fps"], r["gpu_ms"] or 0, r["cpu_ms"]))
        el, last = time.time() - t, seen[-6:]
        ok = len(last) == 6 and all(last) and all(max(abs(v[i] - st.median(w[i] for w in last)) for v in last) <= 0.06 * max(st.median(w[i] for w in last), 0.1) for i in (0, 1))
        if (el >= least and ok) or el >= most: return {"seconds": round(el, 1), "stable": bool(ok), "readings": seen}

def passes_of(p, label): return {r["pass"]: r["gpu_ms"] for r in p["passes"] if r["runtime"] == label}

def summary(rows):
    v = [viewport(p) for p in rows]; v = [x for x in v if x]
    med = lambda k: round(st.median([x[k] for x in v if x[k] is not None] or [0]), 2)
    return {k: med(k) for k in ("fps", "frame_ms", "cpu_ms", "gpu_ms")} | {"res": f'{v[-1]["internal_width"]}x{v[-1]["internal_height"]}->{v[-1]["output_width"]}x{v[-1]["output_height"]}', "up": v[-1]["upscaling"]}

def still(m, tag, long=3, short=20):
    """`long` readings over 5 s, as asked, then `short` quick ones: the pass times are of one frame each, so take the middle of many."""
    a = [perf(m, 5000) for _ in range(long)]; b = [perf(m, 100) for _ in range(short)]
    label = viewport(a[-1])["label"]; seen = {}
    for p in a + b:
        for k, v in passes_of(p, label).items(): seen.setdefault(k, []).append(v)
    mid = {k: round(st.median(v), 2) for k, v in seen.items()}
    s = summary(a); s["passes_sum"] = round(sum(mid.values()), 2)
    s["gpu_ms_middle"] = round(st.median([viewport(p)["gpu_ms"] or 0 for p in a + b if viewport(p)]), 2)
    save(f"still-{tag}.json", {"summary": s, "passes_median": mid, "long": a, "short": b})
    say("STILL", tag, json.dumps(s)); say("   ", ", ".join(f"{k} {v}" for k, v in sorted(mid.items(), key=lambda x: -x[1]) if v > 0.1))
    return s

def shot(m, tag):
    r = m.call("viewport_screenshot", path=os.path.join(SHOTS, tag + ".png"), width=1920, height=1080, timeout_seconds=120)
    say("shot", tag, json.dumps({k: r.get(k) for k in ("width", "height", "milliseconds", "ms")}))

def fly(m, tag, path, seconds=20):
    """`path(u)` for u 0..1 gives x, y, pitch; a step about every 50 ms, performance read from another thread."""
    rows, stop, err = [], threading.Event(), []
    def reader():
        while not stop.is_set():
            try: rows.append({"t": round(time.time() - t0, 2), "p": perf(m, 1000)})
            except Exception as e: err.append(str(e)); time.sleep(0.5)
    t0 = time.time(); th = threading.Thread(target=reader); th.start(); n = 0
    while (el := time.time() - t0) < seconds:
        x, y, pitch = path(el / seconds); m.call("level_editor_set_camera", x=x, y=y, z=0.0, yaw=YAW, pitch=pitch); n += 1
        time.sleep(max(0.0, 0.05 * n - (time.time() - t0)))
    stop.set(); th.join()
    s = summary([r["p"] for r in rows]); s["steps"] = n
    label = viewport(rows[-1]["p"])["label"]; seen = {}
    for r in rows:
        for k, v in passes_of(r["p"], label).items(): seen.setdefault(k, []).append(v)
    mid = {k: round(st.median(v), 2) for k, v in seen.items()}
    s["fps_low"] = min(viewport(r["p"])["fps"] for r in rows if viewport(r["p"])); s["cpu_high"] = max(viewport(r["p"])["cpu_ms"] or 0 for r in rows if viewport(r["p"]))
    save(f"move-{tag}.json", {"summary": s, "passes_median": mid, "rows": rows, "errors": err})
    say("MOVE", tag, json.dumps(s), "errors", len(err)); say("   ", ", ".join(f"{k} {v}" for k, v in sorted(mid.items(), key=lambda x: -x[1]) if v > 0.1))

def tri(u): return 1 - abs(2 * u - 1)
def path_ac(u): k = tri(u); return 0.0, Y + 150 * k, -0.07 - 0.33 * k
def path_side(u): return 300.0 * u, Y + 20, -0.3

def profile(m, tag, seconds=15, during=None):
    m.call("profile_start", target="editor", duration_seconds=seconds, wait=False)
    if during: during()
    for _ in range(90):
        time.sleep(1); s = m.call("profile_status")
        if not (s.get("recording") or s.get("running")): break
    out = {"status": s}
    for t in ("profile_gpu", "profile_frame_times", "profile_threads", "profile_top_scopes"):
        try: out[t] = m.call(t, recording="latest", timeout=300)
        except Exception as e: out[t] = {"error": str(e)}; say(t, "failed:", str(e)[:300])
    for n, q in (("gpu_rows", "SELECT name, parent_name, depth, start_ns, duration_ns, metadata FROM profile_events WHERE thread_id = 0 ORDER BY start_ns DESC LIMIT 5000"),
                 ("denoise_rows", "SELECT name, parent_name, depth, start_ns, duration_ns FROM profile_events WHERE thread_id = 0 AND name LIKE 'Denoise%' ORDER BY start_ns LIMIT 5000")):
        try: out[n] = m.call("profile_query_sql", sql=q, limit=5000, recording="latest", timeout=300)
        except Exception as e: out[n] = {"error": str(e)}; say(n, "failed:", str(e)[:300])
    save(f"profile-{tag}.json", out); say("PROFILE", tag, "done")

def rebuilt(m, start=4, most=90):
    """Waits until no 'Rebuild render pipeline' task is left; a changed setting queues one within a moment, or none."""
    t, ran, quiet_since = time.time(), False, None
    while time.time() - t < most:
        d = m.call("tasks_list", status="active", title="Rebuild render pipeline"); rows = d.get("tasks") or []
        if rows: ran, quiet_since = True, None
        elif quiet_since is None: quiet_since = time.time()
        if quiet_since and time.time() - quiet_since >= (1.5 if ran else start): break
        time.sleep(0.5)
    return round(time.time() - t, 1) if ran else 0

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

def setting(m, owner, key, value, **f): m.call("level_editor_set_session_setting", owner=owner, key=key, value=value, **f)  # f: file_path, when several levels are open

# name, change, put back
def parts(m):
    q = lambda v: lambda: setting(m, "rendering", "tsr_quality", v)
    vis = lambda v: lambda: m.call("level_editor_set_object_flags", ids=["meadow"], visible=v)
    cl = lambda v: lambda: m.call("level_editor_set_component_properties", id="voxel_planet", class_name="AtmosphereComponent", properties={"clouds_enabled": v})
    return [("tsr-performance", q("performance"), q("auto")), ("tsr-quality", q("quality"), q("auto")), ("tsr-native", q("native"), q("auto")), ("tsr-off", q("off"), q("auto")),
            ("ao-off", lambda: setting(m, "ambient_occlusion", "quality", "off"), lambda: setting(m, "ambient_occlusion", "quality", "medium")),
            ("cache-rays-4096", lambda: setting(m, "gi", "radiance_cache_rays", "4096"), lambda: setting(m, "gi", "radiance_cache_rays", "0")),
            ("gi-off", lambda: setting(m, "gi", "enabled", "false"), lambda: setting(m, "gi", "enabled", "true")),
            ("clouds-off", cl(False), cl(True)), ("meadow-off", vis(False), vis(True))]

def phase_smoke(m):
    save("tools.json", m.rpc("tools/list", {})); pose(m, "A"); s = settle(m, 20, 120); say("settled A", s["seconds"], s["stable"], s["readings"][-1])
    save("smoke-perf.json", perf(m, 2000))
    for k in POSES: pose(m, k); s = settle(m); say("settled", k, s["seconds"], s["stable"], s["readings"][-1]); shot(m, k)
    pose(m, "A"); settle(m, 5, 20)
    for name, on, off in parts(m):
        try: on(); s = settle(m, 6, 40); say("part", name, s["stable"], s["readings"][-1], "res", summary([perf(m, 500)])["res"])
        except Exception as e: say("part", name, "FAILED", str(e)[:400])
        try: off(); settle(m, 3, 15)
        except Exception as e: say("part", name, "PUT BACK FAILED", str(e)[:400])

def phase_poses(m):
    pose(m, "A"); say("streaming settled", settle(m, 20, 150)["seconds"])
    for k in POSES: pose(m, k); r = settle(m); save(f"settle-{k}.json", r); say("settled", k, r["seconds"], r["stable"]); still(m, k)

def phase_moves(m):
    pose(m, "A"); settle(m, 15, 40); fly(m, "A-C-A", path_ac)
    pose(m, "B"); settle(m, 10, 40); fly(m, "side-B", path_side)

def phase_profiles(m):
    pose(m, "A"); settle(m, 15, 40); profile(m, "A-still")
    pose(m, "A"); settle(m, 5, 20); profile(m, "A-C-A", during=lambda: fly(m, "A-C-A-recorded", path_ac, 15))

def one(m, name, change, readings=2, short=12):
    change(); w = rebuilt(m); r = settle(m, 6, 40); s = still(m, "part-" + name, readings, short); say("   rebuilt for", w, "s, stable", r["stable"]); return s

def phase_tsr(m):
    pose(m, "A"); say("streaming settled", settle(m, 20, 150)["seconds"]); still(m, "part-base-tsr", 2, 12)
    p = {n: on for n, on, _ in parts(m)}
    try:
        for n in ("tsr-performance", "tsr-quality", "tsr-native", "tsr-off"): one(m, n, p[n])
    finally: setting(m, "rendering", "tsr_quality", "auto"); rebuilt(m)

def phase_rest(m):
    pose(m, "A"); say("streaming settled", settle(m, 20, 150)["seconds"]); still(m, "part-base-rest", 2, 12)
    for n, on, off in parts(m)[4:]:
        try: one(m, n, on)
        finally: off(); rebuilt(m)
        settle(m, 4, 30); still(m, "part-base-after-" + n, 1, 12)

def phase_short(m):
    """The parts that matter most, at the usual viewport size."""
    pose(m, "A"); say("streaming settled", settle(m, 20, 150)["seconds"]); still(m, "part2-base", 2, 12); p = {n: (on, off) for n, on, off in parts(m)}
    for n in ("cache-rays-4096", "gi-off", "clouds-off", "tsr-performance", "tsr-native"):
        on, off = p[n]
        try: on(); rebuilt(m); r = settle(m, 6, 40); still(m, "part2-" + n, 2, 12); say("   stable", r["stable"])
        finally: off(); rebuilt(m)
    settle(m, 4, 30); still(m, "part2-base-end", 2, 12)

def phase_explore(m):
    """Not timed: the live window beside the screenshot, and where the ground is under pose A (grass shows only near it)."""
    pose(m, "A"); settle(m, 20, 150); say("window", window_shot(PID, os.path.join(SHOTS, "window-A.png")))
    for h in range(0, 601, 20):
        m.call("level_editor_set_camera", x=0.0, y=Y - h, z=0.0, yaw=YAW, pitch=-0.07); time.sleep(3)
        p = perf(m, 300); st_ = {r["stat"]: r["value"] for r in p["stats"]}
        say("down", h, "blades", st_.get("foliage.blades_drawn"), "gpu", viewport(p)["gpu_ms"], "cpu", viewport(p)["cpu_ms"], "voxel stats", {k: v for k, v in st_.items() if "voxel" in k.lower()})
        if st_.get("foliage.blades_drawn"):
            settle(m, 10, 60); shot(m, f"down-{h}"); say("window", window_shot(PID, os.path.join(SHOTS, f"window-down-{h}.png")))
            if h - getattr(phase_explore, "first", h) >= 60: break
            if not hasattr(phase_explore, "first"): phase_explore.first = h

def phase_ground(m):
    """Not timed: goes down from 560 m below pose A until grass is drawn, with small pictures on the way."""
    pose(m, "A"); settle(m, 15, 100); hits = 0
    for h in range(560, 1101, 20):
        m.call("level_editor_set_camera", x=0.0, y=Y - h, z=0.0, yaw=YAW, pitch=-0.07); time.sleep(4)
        p = perf(m, 300); blades = {r["stat"]: r["value"] for r in p["stats"]}.get("foliage.blades_drawn"); v = viewport(p)
        say("down", h, "blades", blades, "gpu", v and v["gpu_ms"])
        if blades or h % 60 == 20: say(window_shot(PID, os.path.join(SHOTS, f"ground-{h}.png")))
        hits += bool(blades)
        if hits == 2: save("grass.json", {"down": h, "blades": blades}); settle(m, 10, 60); shot(m, "grass")
        if hits >= 4: break

def phase_meadow(m):
    """Timed: the grass shown and hidden where phase ground found it."""
    h = json.load(open(os.path.join(RAW, "grass.json")))["down"]; p = {n: (on, off) for n, on, off in parts(m)}; on, off = p["meadow-off"]
    m.call("level_editor_set_camera", x=0.0, y=Y - h, z=0.0, yaw=YAW, pitch=-0.07); settle(m, 15, 90); still(m, "grass-base", 2, 12)
    try: on(); settle(m, 6, 40); still(m, "grass-meadow-off", 2, 12)
    finally: off()
    settle(m, 6, 40); still(m, "grass-base-end", 2, 12)

def looks(m, tag):
    """The live window at pose A and moved 10 m sideways, 10 m up and 0.02 rad round: whether the bands stay on the ground."""
    for n, x, y, yaw in (("", 0, 0, 0), ("-x10", 10, 0, 0), ("-y10", 0, 10, 0), ("-yaw", 0, 0, 0.02)):
        m.call("level_editor_set_camera", x=float(x), y=Y + y, z=0.0, yaw=YAW + yaw, pitch=-0.07); time.sleep(8)
        say("window", tag + n, window_shot(PID, os.path.join(SHOTS, f"{tag}{n}.png")))
    pose(m, "A"); time.sleep(5); shot(m, tag + "-screenshot"); say(tag, summary([perf(m, 1000)]))

def phase_bands(m):
    pose(m, "A"); settle(m, 20, 150); looks(m, "bands-default")
    setting(m, "rendering", "tsr_quality", "native")
    try: say("rebuilt for", rebuilt(m)); settle(m, 10, 40); looks(m, "bands-native")
    finally: setting(m, "rendering", "tsr_quality", "auto"); rebuilt(m)

def phase_vulkan(m):
    pose(m, "A"); settle(m, 20, 240); looks(m, "bands-vulkan")

TAG = os.environ.get("JOB_TAG", "before-dx12")
VIEWS = {26: "sun-visibility", 5: "world-normals", 43: "normals-buffer", 4: "albedo", 22: "direct", 23: "indirect", 24: "lighting-only", 12: "combined-ao", 10: "shadow-heatmap", 42: "depth"}

def look(m, name):
    say("window", name, window_shot(PID, os.path.join(SHOTS, f"{TAG}-{name}.png")))

def views(m, which):
    try:
        for v in which:
            try: m.call("level_editor_set_debug_view", mode=v); time.sleep(5); look(m, f"view-{VIEWS[v]}")
            except Exception as e: say("view", v, "FAILED", str(e)[:300])
    finally: m.call("level_editor_set_debug_view", mode=0); time.sleep(3)

def phase_isolate(m):
    """The band view as it is, then with one part off at a time, then the debug views."""
    pose(m, "A"); settle(m, 20, 200); look(m, "base"); say("base", summary([perf(m, 1000)]))
    sun = lambda k, v: m.call("level_editor_set_component_properties", id="voxel_sun", class_name="LightComponent", properties={k: v})
    for name, on, off in (("sun-shadows-off", lambda: sun("shadows.cast_shadows", False), lambda: sun("shadows.cast_shadows", True)),
                          ("gi-off", lambda: setting(m, "gi", "enabled", "false"), lambda: setting(m, "gi", "enabled", "true")),
                          ("ao-off", lambda: setting(m, "ambient_occlusion", "quality", "off"), lambda: setting(m, "ambient_occlusion", "quality", "medium"))):
        try: on(); say(name, "rebuilt for", rebuilt(m)); settle(m, 8, 40); look(m, name); say(name, summary([perf(m, 1000)]))
        except Exception as e: say(name, "FAILED", str(e)[:400])
        finally: off(); rebuilt(m); settle(m, 5, 30)
    look(m, "base-again"); views(m, VIEWS)

def hills(m):
    """Two settled views of the low path (0.5 s and 3.5 s): the thin dark lines on the distant hills, lit, as the sun's rays see them, and without its shadow."""
    sun = lambda v: m.call("level_editor_set_component_properties", id="voxel_sun", class_name="LightComponent", properties={"shadows.cast_shadows": v})
    for n, x, y in (("hills-0", 10.0, 6371109.2943), ("hills-3", 70.0, 6371109.6937)):
        m.call("level_editor_set_camera", x=x, y=y, z=-280.0, yaw=1.5708, pitch=0.0); settle(m, 20, 120); look(m, n)
        try: m.call("level_editor_set_debug_view", mode=26); time.sleep(5); look(m, n + "-sun-visibility")
        finally: m.call("level_editor_set_debug_view", mode=0); time.sleep(3)
        try: sun(False); time.sleep(12); look(m, n + "-sun-shadows-off")
        finally: sun(True); time.sleep(5)

def phase_views(m):
    pose(m, "A"); settle(m, 20, 200); look(m, "base"); views(m, (26, 5, 22, 23, 42))
    hills(m)

def phase_api(m):
    """Timed: pass and CPU times of the same still view, for one backend against the other."""
    pose(m, "A"); say("settled", settle(m, 25, 200)); still(m, "api-" + TAG, 3, 25); profile(m, "api-" + TAG, 10); look(m, "api")

def flight(m, name, keys, captures=(), step=1/60, limit=20):
    """viewport_flight in world poses (x, y, z, yaw, pitch per key); gives the frames as (seconds, x, y, z, altitude)."""
    d = os.path.join(J, "survey", name); os.makedirs(d, exist_ok=True)
    a = {"folder": d, "keys": [dict(zip(("seconds", "x", "y", "z", "yaw", "pitch"), map(float, k))) for k in keys], "captures": list(captures), "settle_limit_seconds": limit, "timeout_seconds": 600}
    if step: a["step_seconds"] = step
    m.call("viewport_flight", timeout=700, **a)
    r = json.load(open(os.path.join(d, "flight.json"), encoding="utf-8")); out = []
    for f in r["frames"]:
        c = f["camera"]; q = c.get("position") or [c["x"], c["y"], c["z"]]; out.append((f["seconds"], *q, f["altitude"]))
    return out

def phase_survey(m):
    """Not timed: the ground's height over 640 x 600 m around the start from the flights' altitude, the flattest 160 m paths with a slight turn, each flown at 1.7 m."""
    import math, bisect
    keys, t = [], 0.0
    for i in range(17):  # lines along z, 40 m apart
        x = -320 + 40 * i; a, b = (-300, 300) if i % 2 == 0 else (300, -300)
        for z in (a, b): keys.append((t, x, Y - 300, z, 0, -0.5)); t += 2.5 if z == a else 0.25
    rows = flight(m, "raster", keys); say("survey frames", len(rows), "altitude", min(r[4] for r in rows), max(r[4] for r in rows), "first", rows[0])
    lines = {}
    for _, x, y, z, h in rows:
        i = round((x + 320) / 40)
        if abs(x - (-320 + 40 * i)) < 1: lines.setdefault(i, {})[round(z, 2)] = y - h
    lines = {i: sorted(v.items()) for i, v in lines.items()}
    def on(i, z):
        L = lines[i]; k = min(max(bisect.bisect(L, (z,)), 1), len(L) - 1); (a, u), (b, v) = L[k-1], L[k]
        return u + (v - u) * (z - a) / (b - a)
    def ground(x, z):
        f = (x + 320) / 40; i = min(max(int(f), 0), 15); w = f - i
        return on(i, z) * (1 - w) + on(i + 1, z) * w
    def path(x, z, yaw, turn=0.25):  # 17 poses, 10 m apart; ahead is (sin yaw, -cos yaw)
        p = [(x, z, yaw)]
        for k in range(16):
            h = yaw if k < 8 else yaw + turn; x += 10 * math.sin(h); z -= 10 * math.cos(h); p.append((x, z, h if k != 7 else yaw + turn / 2))
        return p
    found = []
    for x in range(-280, 281, 20):
        for z in range(-280, 281, 20):
            for k in range(8):
                p = path(x, z, k * math.pi / 4)
                if any(abs(a) > 300 or abs(b) > 280 for a, b, _ in p): continue
                g = [ground(a, b) for a, b, _ in p]; d = [v - u for u, v in zip(g, g[1:])]
                found.append((max(map(abs, d)) + 0.5 * max(abs(v - u) for u, v in zip(d, d[1:])), max(g) - min(g), p))
    found.sort(key=lambda f: f[0]); chosen = []
    for f in found:
        c = f[2][8]
        if all(math.hypot(c[0] - o[2][8][0], c[1] - o[2][8][1]) > 120 for o in chosen): chosen.append(f)
        if len(chosen) == 5: break
    for n, (score, rise, p) in enumerate(chosen):
        try:
            high = flight(m, f"fine-{n}", [(k * 0.5, a, ground(a, b) + 12, b, h, 0) for k, (a, b, h) in enumerate(p)])
            at = [min(high, key=lambda r: abs(r[0] - k * 0.5)) for k in range(17)]
            low = [(k * 0.5, a, r[2] - r[4] + 1.7, b, h, 0) for k, ((a, b, h), r) in enumerate(zip(p, at))]
            save(f"low-{n}.json", low); r = flight(m, f"low-{n}", low, (0.5, 2.5, 4.5, 6.5), limit=40)
            hs = [q[4] for q in r]; say("path", n, "score", round(score, 2), "rise", round(rise, 1), "start", [round(v, 1) for v in p[0]], "height above ground", round(min(hs), 2), "to", round(max(hs), 2), "mean", round(sum(hs) / len(hs), 2))
        except Exception as e: say("path", n, "FAILED", str(e)[:400])

def outline(m, tag):
    """The selection as the editor tells it, and the middle of 12 readings of the outline's passes."""
    q = m.call("level_editor_query_scene"); r = [perf(m, 150) for _ in range(12)]; label = viewport(r[-1])["label"]; ps = [passes_of(p, label) for p in r]
    say("outline", tag, "| selection:", json.dumps({k: v for k, v in q.items() if "select" in k.lower()} or q)[:300], "|", {n: round(st.median([p.get(n) or 0 for p in ps]), 3) for n in ("SelectionOutline", "SelectionMaskClear", "MeshSelectionSelect", "MeshSelectionMask")})

def phase_select(m):
    """Low (A) and high (D): the selection as it is, cleared, and with a cube selected. The cube is taken back; nothing is saved."""
    hills(m)
    for k in ("A", "D", "A"):
        pose(m, k); settle(m, 10, 90); outline(m, k + " as it is")
    for k in ("D", "A"):
        pose(m, k); settle(m, 8, 60); m.call("level_editor_select_object"); time.sleep(5); outline(m, k + " cleared")
        x, dy, _ = POSES[k]; made = None
        try:
            made = m.call("level_editor_spawn_object", name="outline test cube", position=[x - 0.09 * 8, Y + dy - 2, 8.0], components=[{"class_name": "StaticMeshComponent", "properties": {"mesh_asset": "meshes/primitives/SM_Cube.fbx"}}])
            i = made.get("id") or made.get("object_id") or (made.get("object") or {}).get("id"); m.call("level_editor_select_object", id=i); time.sleep(6); outline(m, k + " cube selected"); look(m, "outline-" + k)
            m.call("level_editor_select_object"); time.sleep(5); outline(m, k + " cube there, cleared")
        except Exception as e: say("cube", k, "FAILED", str(e)[:400], json.dumps(made)[:300])
        finally:
            if made: m.call("level_editor_undo", steps=1); time.sleep(2)

REFPOSES = (("intel_sponza", "nave11", (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572)), ("intel_sponza", "open", (-8.0, 7.0, -0.4, 1.571, 0.0)), ("intel_sponza", "open-up", (-8.0, 1.7, -0.4, 1.571, 0.2)), ("intel_sponza_curtains", "nave06", (-2.7, 1.7, -2.45, 0.0, 0.0)))
REFVIEWS = ((22, "direct"), (23, "indirect"), (28, "gi-irradiance"), (36, "probes-alone"), (4, "albedo"), (6, "roughness"), (7, "metallic"))

def at_reference_poses(m, work):
    for level, name, v in REFPOSES:
        f = PROJECT + "/scene/" + level + ".level"; say("open", m.call("editor_open_file", path=f.replace("/", "\\")))
        for i in range(180):
            try: m.call("level_editor_get_camera", file_path=f); break
            except Exception as e:
                if i % 30 == 0: say("waiting:", str(e)[:200])
                time.sleep(1)
        try: m.call("level_editor_set_keep_rendering", keep=True, file_path=f)
        except Exception as e: say("keep rendering:", str(e)[:120])
        m.call("level_editor_set_camera", x=v[0], y=v[1], z=v[2], yaw=v[3], pitch=v[4], file_path=f)
        r = settle(m, 45, 180); say(level, name, "loaded", r["seconds"], r["stable"], "at", m.call("level_editor_get_camera", file_path=f), summary([perf(m, 1000)]))
        q = [{r["pass"]: r["gpu_ms"] for r in perf(m, 500)["passes"]} for _ in range(8)]; q = {k: round(st.median(x.get(k, 0) for x in q), 3) for k in q[0]}; save(f"still-passes-{TAG}-{name}.json", q); say("denoise", name, {k: v for k, v in q.items() if k.startswith("Denoise")})
        def view(mode, n, wait=5):
            if os.environ.get("JOB_REF_RESUME") and os.path.exists(os.path.join(SHOTS, f"{TAG}-ref-{name}-{n}.png")): return
            try: m.call("level_editor_set_debug_view", mode=mode, file_path=f); time.sleep(wait); look(m, f"ref-{name}-{n}")
            except Exception as e: say("view", n, "FAILED", str(e)[:300])
        try: work(name, view, f)
        finally: m.call("level_editor_set_debug_view", mode=0, file_path=f)

def motion(m, f, modes=((22, "direct"), (23, "indirect"), (0, "lit"))):
    """Curtains, nave 05 (9.3 s) moving and settled, as light alone: direct, indirect, both, and lit."""
    ks = [k for k in json.load(open(os.path.join(J, "flights", "nave.json")))["keys"] if 7.5 <= k["seconds"] <= 11]
    ks = [{**{a: float(k[a]) for a in ("x", "y", "z", "yaw", "pitch")}, "seconds": k["seconds"] - 7.5} for k in ks]
    for mode, n in modes:
        d = os.path.join(J, "survey", f"{TAG}-nave05-{n}"); os.makedirs(d, exist_ok=True)
        try:
            m.call("level_editor_set_debug_view", mode=mode, file_path=f); time.sleep(3)
            m.call("viewport_flight", timeout=700, folder=d, keys=ks, captures=[1.8], step_seconds=1/60, settle_limit_seconds=30, timeout_seconds=600, viewport=f); say("flown in view", n, os.listdir(d))
        except Exception as e: say("flight", n, "FAILED", str(e)[:400])

def small_sun_level():
    """A second copy of the curtains level; only the sun's disk is 0.268 instead of 2.5 degrees. phase_shade deletes it."""
    a, b = (os.path.join(PROJECT, "scene", n + ".level") for n in ("intel_sponza_curtains", "curtains_small_sun"))
    s = open(a, encoding="utf-8", newline="").read(); key = '"angular_radius_degrees": 2.5'; old = json.loads(s); hits = [i for i in range(len(s)) if s.startswith(key, i)]
    suns = lambda d: [(o, i) for o, c in d["components"].items() for i, x in enumerate(c) if x["class_name"] == "LightComponent" and x["data"]["general"]["light_type"] == "Directional" and x["data"]["intensity"]["intensity"] == 2]
    (o, i), = suns(old)
    for h in hits:  # the one place whose change alters the sun's light and nothing else
        t = s[:h] + '"angular_radius_degrees": 0.268' + s[h + len(key):]; new = json.loads(t); q = json.loads(s)
        q["components"][o][i]["data"]["emitter_disk"]["angular_radius_degrees"] = 0.268
        if new == q: open(b, "w", encoding="utf-8", newline="").write(t); say("second copy of the level:", b, o, "disk", new["components"][o][i]["data"]["emitter_disk"]); return b
    raise RuntimeError("the sun's disk was not found")

def small_sun_motion(m, f):
    global TAG
    tag = TAG
    try: TAG = tag + "-smallsun"; motion(m, f, ((22, "direct"),))
    finally: TAG = tag

def phase_lens(m):
    """Curtains nave 05 and plain Sponza nave 11, final picture twice and the Lens times; with the lens2 editor also the lens component switched off and on while the picture is watched. Nothing is saved."""
    global REFPOSES
    kept, REFPOSES = REFPOSES, (("intel_sponza_curtains", "nave05", (-3.3, 1.7, -2.0, 0.0, 0.0)), ("intel_sponza", "nave11", (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572)))
    def times(name, n=8):
        got = [{r["pass"]: r["gpu_ms"] for r in perf(m, 500)["passes"] if "lens" in r["pass"].lower()} for _ in range(n)]
        out = {k: round(st.median(x.get(k, 0) for x in got), 3) for k in sorted({k for x in got for k in x})}; say("lens times", name, out); save(f"lens-{TAG}-{name}.json", out)
    def work(name, view, f):
        view(0, "final-a", 5); view(0, "final-b", 5); times(name)
        if name == "nave05" and "lens2" in TAG: lens_switch(m, f, view, times)
    try: at_reference_poses(m, work)
    finally: REFPOSES = kept

def lens_switch(m, f, view, times):
    """The lens component of the curtains level off and on, six times, while another thread reads the window's picture as fast as it can."""
    import hashlib
    sha = lambda: hashlib.sha256(open(f, "rb").read()).hexdigest()[:16]
    was = sha(); comps = m.call("level_editor_get_components", id="object_2669"); say("lens object", str(comps)[:200]); assert "CameraLensComponent" in str(comps)
    rows, marks, stop, t0 = [], [], threading.Event(), time.time()
    def watch():
        while not stop.is_set():
            got = window_grab(PID)
            if got:
                W, H, raw, ok = got; px = b"".join(raw[(y * W + int(W * .3)) * 4:(y * W + int(W * .9)) * 4] for y in range(int(H * .35), int(H * .75), 12)); g = px[1::16]
                rows.append((round(time.time() - t0, 3), round(sum(g) / len(g), 2), sum(v < 2 for v in g) * 100 // len(g), bool(ok)))
    def switch(on): marks.append((round(time.time() - t0, 3), on)); m.call("level_editor_set_component_enabled", id="object_2669", class_name="CameraLensComponent", enabled=on)
    th = threading.Thread(target=watch); th.start()
    try:
        time.sleep(3)
        for i in range(6):
            switch(False); time.sleep(3)
            if i == 0: view(0, "lens-off", 1); times("nave05-lens-off", 3)
            switch(True); time.sleep(3)
    finally: stop.set(); th.join(); m.call("level_editor_set_component_enabled", id="object_2669", class_name="CameraLensComponent", enabled=True)
    time.sleep(3); view(0, "lens-on-again", 3); times("nave05-lens-on-again", 3)
    gaps = sorted(b[0] - a[0] for a, b in zip(rows, rows[1:])); means = [r[1] for r in rows]
    say("lens switched", len(marks), "times, pictures", len(rows), "one every", round(gaps[len(gaps) // 2], 3), "s, longest gap", round(gaps[-1], 3), "brightness", min(means), "to", max(means), "largest share of black pixels", max(r[2] for r in rows), "% smallest", min(r[2] for r in rows), "% capture failed", sum(not r[3] for r in rows))
    save(f"lens-switch-{TAG}.json", {"marks": marks, "rows": rows}); say("level file unchanged", sha() == was)

def phase_raycounts(m):
    """Curtains: rays each stream asked for in a frame, settled at nave 05 and 06 and while the camera moves between them; at the project's settings, then at true defaults (Automatic upscaling, GI pixels_16, reflections half: only those have gi_pixels streams)."""
    global REFPOSES
    kept, REFPOSES = REFPOSES, (("intel_sponza_curtains", "nave05", (-3.3, 1.7, -2.0, 0.0, 0.0)),)
    rays = lambda p: {r["stat"][5:]: r["value"] for r in p["stats"] if r["stat"].startswith("rays.") and "bytes" not in r["stat"] and r["value"]}
    def work(name, view, f):
        out = {}; at = lambda x, z: m.call("level_editor_set_camera", x=x, y=1.7, z=z, yaw=0.0, pitch=0.0, file_path=f)
        def take(label):
            for n, x, z in (("nave05", -3.3, -2.0), ("nave06", -2.7, -2.45)):
                at(x, z); settle(m, 8, 60); p = perf(m, 1000); out[label + " " + n] = rays(p); say("rays", label, n, out[label + " " + n], summary([p]))
            mv = []
            for i in range(24): t = (i % 12) / 12; at(-3.3 + 0.6 * t, -2.0 - 0.45 * t); mv.append(rays(perf(m, 100)))
            out[label + " moving"] = {k: st.median(x.get(k, 0) for x in mv) for k in sorted({k for x in mv for k in x})}; say("rays", label, "moving", out[label + " moving"])
        try:
            take("own")
            setting(m, "gi", "quality", "pixels_16", file_path=f); setting(m, "gi", "reflections", "half", file_path=f); setting(m, "rendering", "tsr_quality", "auto", file_path=f); say("true defaults, rebuilt for", rebuilt(m)); settle(m, 15, 90); take("defaults")
        finally:
            setting(m, "gi", "quality", "probes", file_path=f); setting(m, "gi", "reflections", "off", file_path=f); setting(m, "rendering", "tsr_quality", "performance", file_path=f); rebuilt(m); save(f"raycounts-{TAG}.json", out)
    try: at_reference_poses(m, work)
    finally: REFPOSES = kept

def sun_motion(m, f):
    """Curtains, nave 05 moving and settled in view 22 (direct light): the upscaler as the project sets it, then off (every display pixel drawn)."""
    global TAG
    tag = TAG
    try:
        motion(m, f, ((22, "direct"),))
        setting(m, "rendering", "tsr_quality", "off", file_path=f); setting(m, "rendering", "render_scale", "1", file_path=f); say("upscaler off, rebuilt for", rebuilt(m)); settle(m, 15, 90); say(summary([perf(m, 1000)]))
        TAG = tag + "-noupscale"; motion(m, f, ((22, "direct"),))
    finally:
        TAG = tag; setting(m, "rendering", "render_scale", "0.75", file_path=f); setting(m, "rendering", "tsr_quality", "performance", file_path=f); rebuilt(m)  # only this session's; the project file is not written

def phase_sunmotion(m):
    """Only the two flights phase_shade missed: nave 05 in view 22 with the upscaler off, and the level copy with the small sun with the upscaler as the project sets it."""
    global REFPOSES
    kept, REFPOSES = REFPOSES, (("curtains_small_sun", "smallsun", (-2.7, 1.7, -2.45, 0.0, 0.0)), ("intel_sponza_curtains", "nave05", (-2.7, 1.7, -2.45, 0.0, 0.0)))
    small = small_sun_level()
    def work(name, view, f):
        try: small_sun_motion(m, f) if name == "smallsun" else sun_motion(m, f)
        except Exception as e: say("sun motion FAILED", str(e)[:500])
    try: at_reference_poses(m, work)
    finally: REFPOSES = kept; os.remove(small); say("second copy of the level deleted", not os.path.exists(small))

def phase_navemotion(m):
    """Curtains nave 05 in view 22, moving and settled: the project's upscaler; off with every display pixel drawn; off at the size the project draws (stretched)."""
    global REFPOSES, TAG
    kept, REFPOSES = REFPOSES, (("intel_sponza_curtains", "nave05", (-2.7, 1.7, -2.45, 0.0, 0.0)),)
    def work(name, view, f):
        global TAG
        try: sun_motion(m, f)
        except Exception as e: say("sun motion FAILED", str(e)[:500])
        tag = TAG
        try:
            setting(m, "rendering", "tsr_quality", "off", file_path=f); setting(m, "rendering", "render_scale", "0.5", file_path=f); say("upscaler off at half size, rebuilt for", rebuilt(m)); settle(m, 15, 90); say(summary([perf(m, 1000)]))
            TAG = tag + "-noupscale-half"; motion(m, f, ((22, "direct"),))
        except Exception as e: say("half size FAILED", str(e)[:500])
        finally:
            TAG = tag; setting(m, "rendering", "render_scale", "0.75", file_path=f); setting(m, "rendering", "tsr_quality", "performance", file_path=f); rebuilt(m)
    try: at_reference_poses(m, work)
    finally: REFPOSES = kept

def phase_reference(m):
    """Not timed: final picture, light and material views, the path-traced reference gathering for two minutes (and its diffuse part), then final and indirect with gi pixels_16 and with reflections."""
    def work(name, view, f):
        view(0, "final", 3); p = perf(m, 1000); save(f"ref-stats-{TAG}-{name}.json", p["stats"])
        say("statistics", name, {r["stat"]: r["value"] for r in p["stats"] if r["stat"].startswith(("meshes.hit", "meshes.ray", "meshes.vg", "rays."))})
        for mode, n in REFVIEWS: view(mode, n)
        if name.startswith("open"): view(62, "reference-60s", 60); view(63, "reference-diffuse-60s", 60); view(0, "final-again", 15); return  # sunlit floor, sky and shaded wall in one frame
        for mode, n in ((62, "reference"), (63, "reference-diffuse")):
            view(mode, n + "-40s", 40); view(mode, n + "-80s", 40); view(mode, n + "-120s", 40)
        view(0, "final-again", 15)
        for key, on, off, n in (("quality", "pixels_16", "probes", "pixels16"), ("reflections", "half", "off", "reflections")):
            try: setting(m, "gi", key, on, file_path=f); say(n, "rebuilt for", rebuilt(m)); settle(m, 15, 60); view(0, n + "-final", 3); view(23, n + "-indirect")
            except Exception as e: say(n, "FAILED", str(e)[:400])
            finally: setting(m, "gi", key, off, file_path=f); rebuilt(m)
        if name == "nave06": motion(m, f)
    at_reference_poses(m, work)

def phase_shade(m):
    """The dark shade first: nave 11 and the first aisle pose (vaults beside the sunlit strip), indirect light and the path-traced indirect light from one settled frame."""
    global REFPOSES
    kept, REFPOSES = REFPOSES, (REFPOSES[0], ("intel_sponza", "aisle00", (-6.5, 1.7, -4.8, 1.571, 0.0)), ("intel_sponza", "nave01", (-5.833552631578947, 1.7, -0.5225609756097561, 1.571, 0.010937499813735485)), REFPOSES[2], ("intel_sponza_curtains", "nave05", (-2.7, 1.7, -2.45, 0.0, 0.0)), ("curtains_small_sun", "smallsun", (-2.7, 1.7, -2.45, 0.0, 0.0)))
    small = small_sun_level()
    def work(name, view, f):
        if name == "nave01": view(0, "final", 3); view(23, "indirect"); view(22, "direct"); return  # sunlit floor and the two shaded walls
        if name == "open-up": view(0, "final", 3); view(24, "light"); view(62, "reference-60s", 60); view(24, "light-again", 15); return  # 24 and 62 are both linear light
        if name == "nave05":
            try: sun_motion(m, f)
            except Exception as e: say("sun motion FAILED", str(e)[:500])
            return
        if name == "smallsun": small_sun_motion(m, f); return
        view(0, "final", 3); view(23, "indirect")
        for t in ("40s", "80s", "120s"): view(63, "reference-diffuse-" + t, 40)
        view(23, "indirect-again", 15); view(22, "direct"); view(4, "albedo"); view(7, "metallic")
    try: at_reference_poses(m, work)
    finally:
        REFPOSES = kept; os.remove(small); say("second copy of the level deleted", not os.path.exists(small))

def phase_refplain(m):
    """Not timed: final and indirect only, for the run without ray queries."""
    def work(name, view, f): view(0, "final", 3); view(22, "direct"); view(23, "indirect")
    at_reference_poses(m, work)

def on_paths():
    """Every key of the flights and the middle between two of them, as (name, pose); plus the stored view, the gallery and the floor."""
    out = [("stored", (-8.80743, 1.592219, -0.858258, 1.757397, 0.195558)), ("gallery", (-7.0, 7.0, 4.6, 1.2, -0.2)), ("floor", (-3.0, 3.2, 0.0, 1.571, -0.6))]
    for n in ("nave", "aisle"):
        ks = json.load(open(os.path.join(J, "flights", n + ".json")))["keys"]; q = [tuple(float(k[a]) for a in ("x", "y", "z", "yaw", "pitch")) for k in ks]
        for i, k in enumerate(q):
            if i and q[i - 1] == k: continue
            if i: out.append((f"{n}-{i-1:02}b", tuple((u + v) / 2 for u, v in zip(q[i - 1], k))))
            out.append((f"{n}-{i:02}", k))
    return out

def caches(when):
    """Every driver pipeline cache file this start can write: the slot's target folder, the private home, the project."""
    base = os.path.join(os.environ.get("CARGO_TARGET_DIR", r"D:\pulsar-builds\target-2"), "pulsar"); found = glob.glob(os.path.join(base, "*"))
    for root in (os.path.dirname(os.path.dirname(os.environ["APPDATA"])), PROJECT):
        for d, _, fs in os.walk(root): found += [os.path.join(d, f) for f in fs if "pipeline_cache" in f]
    say("CACHES", when, {f: os.path.getsize(f) for f in sorted(set(found))})

def phase_drawn(m):
    """Start, draw, picture: for a start on the other graphics API's cache."""
    pose(m, "A"); r = settle(m, 20, 240); say("level drawn", r["seconds"], r["stable"], summary([perf(m, 1000)])); look(m, "drawn"); caches("drawn")

def play_camera(before=False):
    """The camera Play was given: it is written to target/pie/play.level. Removed before Play, because a Play that gets no camera keeps the one an earlier Play left in that file."""
    f = os.path.join(os.environ.get("JOB_PROJECT") or os.path.join(J, "project"), "target", "pie", "play.level")
    if before:
        if os.path.exists(f): os.remove(f)
        return
    def find(v):
        if isinstance(v, dict):
            if isinstance(v.get("camera"), dict) and "yaw" in v["camera"]: return v["camera"]
            v = list(v.values())
        return next((c for c in map(find, v) if c), None) if isinstance(v, list) else None
    try: say("CAMERA GIVEN TO PLAY:", find(json.load(open(f, encoding="utf-8"))) or "NONE, so the game starts from its default camera")
    except Exception as e: say("play.level not read", str(e)[:200])

def phase_play(m):
    """The planet drawn, then Play, Stop, Play, Stop: when each step is seen, polled every 50 ms from another thread's readings."""
    clock = lambda: time.strftime("%H:%M:%S")
    r = settle(m, 30, 240); say("level drawn", clock(), "settled", r["seconds"], r["stable"], summary([perf(m, 1000)])); shot(m, f"play-{TAG}-editor"); caches("level drawn"); look(m, "play-window"); say("open levels and scene", str(m.call("level_editor_query_scene"))[:300])
    for n in range(1, int(os.environ.get("JOB_PLAYS", "2")) + 1):
        rows, stop, before = [], threading.Event(), {r["label"] for r in perf(m, 100)["runtimes"]}
        def reader():
            while not stop.is_set():
                a = time.time() - t0
                try: rows.append({"from": round(a, 3), "to": round(time.time() - t0, 3), "runtimes": [{k: r.get(k) for k in ("label", "fps", "frame_ms", "output_width", "output_height")} for r in perf(m, 50)["runtimes"]]}); rows[-1]["to"] = round(time.time() - t0, 3)
                except Exception as e: rows.append({"from": round(a, 3), "error": str(e)[:200]}); time.sleep(0.05)
        play_camera(before=True); t0 = time.time(); say(f"PLAY {n} pressed", clock(), f"{t0 % 60:.3f} s of the minute"); m.call("level_editor_play_control", action="play")
        th = threading.Thread(target=reader); th.start(); seen = {}
        while time.time() - t0 < 180:
            p = m.call("level_editor_query_scene")["play"]; el = round(time.time() - t0, 2)
            if p["last_error"]: say("PLAY FAILED", p["last_error"]); break
            if not p["building"]: seen.setdefault("build ended", el)
            if p["running"]: seen.setdefault("running", el)
            new = [x for r in rows for x in r.get("runtimes", []) if x["label"] not in before and x["fps"]]
            for w in (1, 3, 6, 10, 15, 25, 35):  # the game takes over the level's own viewport and has no reading of its own: the window tells what is drawn
                if "running" in seen and el >= seen["running"] + w and f"window +{w} s" not in seen:
                    look(m, f"play-window-{n}-plus{w}"); seen[f"window +{w} s"] = [el, round(time.time() - t0, 2)]
            if "window +35 s" in seen: break
            if new: seen.setdefault("first reading with frames of the game", next(r["to"] for r in rows if any(x["label"] not in before and x["fps"] for x in r.get("runtimes", [])))); break
            time.sleep(0.05)
        try:
            a = time.time(); q = m.call("viewport_screenshot", camera="play", path=os.path.join(SHOTS, f"play-{TAG}-{n}.png"), timeout_seconds=60); seen["game picture asked, written"] = [round(a - t0, 2), round(time.time() - t0, 2)]
        except Exception as e: say("game picture FAILED", str(e)[:300])
        time.sleep(10); stop.set(); th.join(); save(f"play-{TAG}-{n}.json", {"seen": seen, "rows": rows})
        gaps = [round(b["from"] - a["from"], 2) for a, b in zip(rows, rows[1:]) if b["from"] - a["from"] > 0.5]; say(f"PLAY {n}", json.dumps(seen), "readings", len(rows), "long gaps between readings", gaps[:20], "labels", sorted({x["label"] for r in rows for x in r.get("runtimes", [])} - before))
        play_camera(); m.call("level_editor_play_control", action="stop"); say(f"STOP {n}", clock()); time.sleep(8); say("after stop", m.call("level_editor_query_scene")["play"]); caches(f"after stop {n}"); look(m, f"play-window-after-stop-{n}")

def picture_mean(path):
    """Average brightness, 0 to 255, of the whole picture and of its upper and lower half, and its brightest value."""

    r = subprocess.run([sys.executable, os.path.join(J, "picstat.py"), path, "halves"], capture_output=True, text=True); return r.stdout.split() or r.stderr[-200:]

def phase_playdark(m):
    """Play with pictures of the game and of the window at set seconds after pressing Play; the second Play starts with the view turned by 0.1 rad."""
    clock = lambda: time.strftime("%H:%M:%S"); at = [s for s in (1, 3, 6, 10, 15, 25, 35, 60, 90, 120, 150, 180) if s <= int(os.environ.get("JOB_UNTIL", "180"))]; out = []
    tools = [t["name"] for t in m.rpc("tools/list", {}, 60).get("tools", [])]; say("tools with game, play or camera in the name", [t for t in tools if any(w in t for w in ("game", "play", "camera", "pawn", "player"))])
    r = settle(m, 30, 240); say("level drawn", clock(), "settled", r["seconds"], r["stable"]); shot(m, f"play-{TAG}-editor"); caches("level drawn"); look(m, "play-window")
    for n in range(1, int(os.environ.get("JOB_PLAYS", "2")) + 1):
        cam = m.call("level_editor_get_camera"); say("editor camera before Play", n, cam)
        if n == 2: m.call("level_editor_set_camera", x=cam["x"], y=cam["y"], z=cam["z"], yaw=cam["yaw"] + 0.1, pitch=cam["pitch"]); time.sleep(3); say("turned to", m.call("level_editor_get_camera"))
        play_camera(before=True); t0 = time.time(); say(f"PLAY {n} pressed", clock(), f"{t0 % 60:.3f} s of the minute"); m.call("level_editor_play_control", action="play"); running = None
        for s in at:
            while time.time() - t0 < s:
                p = m.call("level_editor_query_scene")["play"]
                if p["last_error"]: say("PLAY FAILED", p["last_error"]); break
                if p["running"] and running is None: running = round(time.time() - t0, 2); say("game running after", running, "s", p)
                time.sleep(0.05)
            row = {"play": n, "planned": s, "window at": round(time.time() - t0, 2)}; look(m, f"dark-{n}-w{s:03d}")
            f = os.path.join(SHOTS, f"{TAG}-dark-{n}-g{s:03d}.png")
            try: row["game at"] = round(time.time() - t0, 2); m.call("viewport_screenshot", camera="play", path=f, timeout_seconds=20); row["game written"] = round(time.time() - t0, 2); row["mean, upper, lower, brightest"] = picture_mean(f)
            except Exception as e: row["game picture"] = str(e)[:160]
            say(json.dumps(row)); out.append(row)
        say("scene while playing", str(m.call("level_editor_query_scene"))[:1500]); save(f"playdark-{TAG}.json", out)
        play_camera(); m.call("level_editor_play_control", action="stop"); say(f"STOP {n}", clock()); time.sleep(8); say("after stop", m.call("level_editor_query_scene")["play"]); caches(f"after stop {n}"); look(m, f"dark-{n}-after-stop")
        if n == 2: m.call("level_editor_set_camera", x=cam["x"], y=cam["y"], z=cam["z"], yaw=cam["yaw"], pitch=cam["pitch"])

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

def phase_farbands(m):
    """voxel_planet from where Play starts, looking at the green hills: the live window, then viewport_screenshot at 2560x1440."""
    m.call("level_editor_set_camera", x=0.0, y=6371169.0, z=0.0, yaw=0.0, pitch=-0.08); r = settle(m, 25, 150); say("settled", r["seconds"], r["stable"], "camera", m.call("level_editor_get_camera"), summary([perf(m, 1000)]))
    say("window", window_shot(PID, os.path.join(SHOTS, f"farbands-{TAG}-window.png"))); say("picture", json.dumps(m.call("viewport_screenshot", path=os.path.join(SHOTS, f"farbands-{TAG}.png"), width=2560, height=1440, timeout_seconds=180))[:400])

def phase_planetstill(m):
    """Voxel planet at rest: the level's own view, eye height over the ground, and 150 m up; then 0.25 m steps sideways at eye height. Pass times, whole frame, and the ray and GI counters (rays.*, gi.*)."""
    out = {}
    def take(n, reads):
        S, P = {}, {}
        for p in reads:
            for r in p["stats"]:
                if r["stat"].startswith(("rays.", "gi.")) and "bytes" not in r["stat"]: S.setdefault(r["stat"], []).append(r["value"])
            for r in p["passes"]: P.setdefault(r["pass"], []).append(r["gpu_ms"] or 0)
        out[n] = {"summary": summary([reads[-1]]), "stats": {k: st.median(v) for k, v in S.items()}, "passes": {k: round(st.median(v), 3) for k, v in P.items()}, "gpu_ms": st.median(viewport(p)["gpu_ms"] or 0 for p in reads), "fps": st.median(viewport(p)["fps"] or 0 for p in reads)}
        say("STILL", n, "gpu", out[n]["gpu_ms"], "fps", out[n]["fps"], out[n]["summary"]); say("COUNTERS", n, {k: v for k, v in out[n]["stats"].items() if v}); say("PASSES", n, sorted(((k, v) for k, v in out[n]["passes"].items() if v >= .05), key=lambda x: -x[1])[:45])
    for n, y, yaw, pitch in (("level-view", Y, YAW, -0.07), ("ground", 6371169.0, 0.0, -0.08), ("150m", Y + 150, YAW, -0.4)):
        m.call("level_editor_set_camera", x=0.0, y=y, z=0.0, yaw=yaw, pitch=pitch); r = settle(m, 25, 150); say(n, "settled", r["seconds"], r["stable"]); take(n, [perf(m, 500) for _ in range(20)])
    mv = []
    for i in range(48): m.call("level_editor_set_camera", x=0.25 * (i % 24 if i % 48 < 24 else 24 - i % 24), y=6371169.0, z=0.0, yaw=0.0, pitch=-0.08); mv.append(perf(m, 100))
    take("ground-moving", mv); save(f"planetstill-{TAG}.json", out)

def cpu_record(m, tag, seconds=6):
    """One recording of the editor, then what the engine's own tools say of it: the median frame's tree, the scopes by own time, the threads."""
    m.call("profile_start", target="editor", duration_seconds=seconds, wait=False); time.sleep(seconds + 1)
    for _ in range(60):
        s = m.call("profile_status")
        if not (s.get("recording") or s.get("running")): break
        time.sleep(1)
    out = {"status": s}
    def ask(n, t, **a):
        try: out[n] = m.call(t, recording="latest", timeout=300, **a)
        except Exception as e: out[n] = {"error": str(e)}; say(n, "failed:", str(e)[:300])
    ask("frame_times", "profile_frame_times", series_limit=5000); ask("threads", "profile_threads"); ask("top", "profile_top_scopes", group="thread", limit=500); ask("top_render", "profile_top_scopes", group="thread", limit=200, thread="Helio Runtimes")
    if tag.startswith("present-"): ask("presents", "profile_query_sql", sql="SELECT name, start_ns, duration_ns, thread_name FROM profile_events WHERE thread_id <> 0 AND name IN ('wgpui: queue.present (draw)', 'wgpui: renderer draw', 'wgpui: acquire swapchain', 'wgpui: queue.submit (draw)', 'helio_frame', 'RenderGraph: queue.submit (graph)') ORDER BY start_ns", limit=5000)
    ask("frames", "profile_query_sql", sql="SELECT start_ns, duration_ns, thread_name FROM profile_events WHERE name = 'helio_frame' AND thread_id <> 0 ORDER BY start_ns", limit=5000)
    save(f"cpu-{tag}.json", out)
    r = out["frames"].get("rows") or []; d = [(x[1] if isinstance(x, list) else x["duration_ns"]) / 1e6 for x in r]
    if d:
        k = sorted(range(len(d)), key=lambda i: d[i])[len(d) // 2]; say("frames", len(d), "median cost", round(d[k], 3), "ms is frame", k)
        ask("breakdown", "profile_frame_breakdown", frame=k, max_depth=40, min_ms=0.05); ask("breakdown_fine", "profile_frame_breakdown", frame=k, max_depth=40, min_ms=0.01); save(f"cpu-{tag}.json", out)
    base = os.path.join(PROJECT, ".pulsar", "profiling", "flamegraph"); f = max(glob.glob(os.path.join(base, "*.pprec")), key=os.path.getmtime, default=None)
    say("CPU", tag, "recording", f, os.path.getsize(f) if f else 0, "bytes")

def cpu_moving(m, tag, keys, **where):
    """The same recorded while viewport_flight moves the camera at the clock's pace."""
    d = os.path.join(J, "survey", "cpu-" + tag); os.makedirs(d, exist_ok=True); err = []
    def go():
        try: m.call("viewport_flight", timeout=700, folder=d, keys=keys, captures=[], settle_limit_seconds=15, timeout_seconds=600, **where)
        except Exception as e: err.append(str(e)[:300])
    t = time.time(); th = threading.Thread(target=go); th.start(); time.sleep(18); t1 = time.time() - t; cpu_record(m, tag); th.join()  # the flight first waits at its start until the picture rests, at most 15 s; get_camera does not follow a flight
    r = json.load(open(os.path.join(d, "flight.json"), encoding="utf-8")); a = r["start"]["ms"] / 1000; F = r["frames"]; w = [f for f in F if not err and a + f["seconds"] >= t1 and a + f["seconds"] <= t1 + 6]
    say("flight began", round(a, 1), "s after the call and lasted", F[-1]["seconds"], "s; recorded from", round(t1, 1), "for 6 s; camera went from", w and w[0]["camera"], "to", w and w[-1]["camera"], err); say("in that time, medians of the flight's own numbers", {k: round(st.median(f[k] for f in w if f[k] is not None), 2) for k in ("interval_ms", "cpu_ms", "gpu_ms")} if w else None)

def phase_cpuplanet(m):
    m.call("level_editor_set_camera", x=0.0, y=6371169.0, z=0.0, yaw=0.0, pitch=-0.08); r = settle(m, 30, 200); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)]))
    if not os.environ.get("JOB_ONLYMOVING"): cpu_record(m, TAG + "-still")
    ks = json.load(open(os.path.join(J, "flights", "planet_low.json")))["keys"]; T = ks[-1]["seconds"]; q = [{a: float(k[a]) for a in ("seconds", "x", "y", "z", "yaw", "pitch")} for k in ks]
    for i in range(1, 5): q += [{**k, "seconds": T * i + (k["seconds"] if i % 2 == 0 else T - k["seconds"])} for k in (q[:len(ks)] if i % 2 == 0 else q[:len(ks)][::-1])[1:]]
    cpu_moving(m, TAG + "-moving", q)

def phase_cpucurtains(m):
    global REFPOSES
    kept, REFPOSES = REFPOSES, (("intel_sponza_curtains", "nave05", (-2.7, 1.7, -2.45, 0.0, 0.0)), ("intel_sponza", "nave11", (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572)))
    ks = [{a: float(k[a]) for a in ("seconds", "x", "y", "z", "yaw", "pitch")} for k in json.load(open(os.path.join(J, "flights", "nave.json")))["keys"]]
    def work(name, view, f): say(summary([perf(m, 1000)])); os.environ.get("JOB_ONLYMOVING") or cpu_record(m, f"{TAG}-{name}-still"); cpu_moving(m, f"{TAG}-{name}-moving", ks, viewport=f)
    try: at_reference_poses(m, work)
    finally: REFPOSES = kept

def gpu_use(tag, samples=4):
    """What every program does on the graphics card right now, from Windows' own counters: percent per program, the busiest engine kind each, mean of a few seconds."""
    ps = "$c=Get-Counter '\\GPU Engine(*)\\Utilization Percentage' -SampleInterval 1 -MaxSamples %d; $c.CounterSamples | ForEach-Object { if ($_.InstanceName -match 'pid_(\\d+)_.*engtype_(.+)$') { [pscustomobject]@{p=[int]$matches[1];e=$matches[2];v=$_.CookedValue} } } | Group-Object p,e | ForEach-Object { $s=($_.Group | Measure-Object v -Sum).Sum/%d; if ($s -gt 0.3) { $q=$_.Group[0]; $n=(Get-Process -Id $q.p -ErrorAction SilentlyContinue).ProcessName; '{0}({1}) {2} {3:N1}%%' -f $n,$q.p,$q.e,$s } }" % (samples, samples)
    r = subprocess.run(["powershell.exe", "-NoProfile", "-c", ps], capture_output=True, text=True, timeout=90); say("GPU USE", tag, "|", "; ".join(r.stdout.split("\n")).strip("; ") or "nothing above 0.3 %", r.stderr[:200].replace("\n", " "))

def real_picture(m, tag, **where):
    """Before anything is timed: a picture of the view with the project's own upscaling, whether it shows a scene (bright enough, not one colour) and whether TSR runs. Raises otherwise."""
    f = os.path.join(SHOTS, f"check-{tag}.png"); w = where.get("viewport") or where.get("file_path"); m.call("viewport_screenshot", path=f, timeout_seconds=60, **({"viewport": w} if w else {})); p = perf(m, 1000); v = viewport(p); t0 = time.time()
    count = lambda p: [{k: r_.get(k) for k in ("label", "frames", "fps", "output_width")} for r_ in p["runtimes"]]
    if v is None: say("EMPTY READING", tag, count(p))
    while v is None and time.time() - t0 < 30: p = perf(m, 1000); v = viewport(p); say("READ AGAIN", tag, round(time.time() - t0, 1), "s", count(p))   # does the frame count rise? then only the reading failed (coordinator, 25 December 19:57Z)
    say("LISTED AGAIN", tag, round(time.time() - t0, 1), "s after the first empty reading"); v = v or {}; look(m, "check-" + tag)

    q = subprocess.run([sys.executable, os.path.join(J, "picstat.py"), f], capture_output=True, text=True); a = [float(x) for x in q.stdout.split()]; tsr = {x["pass"]: x["gpu_ms"] for x in p["passes"] if "TSR" in x["pass"].upper()}
    say("PICTURE", tag, f, "width, height, mean, spread, tiles of 16 with detail, colours:", a or q.stderr[-200:], "TSR", tsr, "viewport", {k: v[k] for k in v if not isinstance(v[k], (list, dict))})
    if not a or a[2] < 2 or a[3] < 3 or a[4] < 3 or a[5] < 150:
        if not os.environ.get("JOB_DARK") or not a or a[2] < .5 or a[5] < 100: raise RuntimeError(f"BLANK PICTURE {tag}: nothing is timed")
        say("DARK PICTURE", tag, "timed all the same")
    if not any((t or 0) > .02 for t in tsr.values()): raise RuntimeError(f"NO TSR {tag}: nothing is timed")

def drawing(m, f=None):
    """Lets level f draw every frame (a viewport at rest stops, then nothing can be read) and says which viewports draw; raises if not exactly one does."""
    m.call("level_editor_set_keep_rendering", keep=True, **({"file_path": f} if f else {})); r = []
    for i in range(60):
        time.sleep(1); r = [(x["id"], x["label"], x["fps"], x["output_width"], x["output_height"]) for x in perf(m, 1000)["runtimes"] if x.get("fps")]
        if len(r) == 1 and i > 4: break
    say("DRAWING", f or "the open level", r)
    if len(r) != 1: raise RuntimeError(f"{[(x['id'], x['state']) for x in perf(m, 500)['runtimes']]} {len(r)} viewports draw, not one: nothing is timed")

def phase_pair(m):
    """One build in one scene (JOB_SCENE: plain, curtains, planet), for A B B A: timed flights without the profiler (10 s still, then moving), two pictures of the still view, then one profiler recording still and one moving."""
    SH = os.environ.get("JOB_SHORT"); sc = os.environ["JOB_SCENE"]; D = os.path.join(J, "pair", sc + "-" + TAG); where = {}
    A = ("seconds", "x", "y", "z", "yaw", "pitch"); load = lambda n: [{a: float(k[a]) for a in A} for k in json.load(open(os.path.join(J, "flights", n + ".json")))["keys"]]
    if sc == "planet":
        v = (0.0, 6371169.0, 0.0, 0.0, -0.08); ks = load("planet_low"); T = ks[-1]["seconds"]; q = list(ks)
        for i in range(1, 5): q += [{**k, "seconds": T * i + (k["seconds"] if i % 2 == 0 else T - k["seconds"])} for k in (ks if i % 2 == 0 else ks[::-1])[1:]]
        ks = q
    else:
        level, v = {"plain": ("intel_sponza", (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572)), "curtains": ("intel_sponza_curtains", (-2.7, 1.7, -2.45, 0.0, 0.0))}[sc]
        f = PROJECT + "/scene/" + level + ".level"; ks = load("nave"); m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); say("open", m.call("editor_open_file", path=f.replace("/", "\\"))); where = {"viewport": f}
        for i in range(180):
            try: m.call("level_editor_get_camera", file_path=f); break
            except Exception as e:
                if i % 30 == 0: say("waiting:", str(e)[:200])
                time.sleep(1)
    m.call("level_editor_set_camera", **dict(zip(("x", "y", "z", "yaw", "pitch"), v)), **({"file_path": f} if where else {})); drawing(m, f if where else None)
    r = settle(m, *((40, 90) if SH else (75, 240))); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)])); at = lambda s: dict(zip(A, (float(s), *v))); real_picture(m, f"{sc}-{TAG}", **where)
    if os.environ.get("JOB_FRONT"): covered(True)
    def go(n, keys, captures=()):
        d = os.path.join(D, n); m.call("viewport_flight", timeout=700, folder=d, keys=keys, captures=list(captures), settle_limit_seconds=10 if SH else 20, timeout_seconds=600, **where)
        x = json.load(open(os.path.join(d, "flight.json"), encoding="utf-8")); F = x["frames"]; I = sorted(z["interval_ms"] for z in F)
        say("FLIGHT", sc, TAG, n, x["resolution"], "settled", x["start"]["settled"], "frames", len(F), "interval p50", round(st.median(I), 2), "p95", round(I[int(len(I) * .95)], 2), "cpu", round(st.median(z["cpu_ms"] for z in F if z["cpu_ms"]), 2), "gpu", round(st.median(z["gpu_ms"] for z in F if z["gpu_ms"]), 2))
    if SH:  # still 8 s, the first 12 s of the path (planet: 16, there and back), one recording at rest; the picture is the check picture
        E = 16 if sc == "planet" else 12; k = [z for z in ks if z["seconds"] < E]; k.append(next(z for z in ks if z["seconds"] >= E)); go("still", [at(0), at(8)]); go("moving", k); m.call("level_editor_set_camera", **dict(zip(("x", "y", "z", "yaw", "pitch"), v)), **({"file_path": f} if where else {})); time.sleep(2); cpu_record(m, f"{sc}-{TAG}-still"); return
    go("still", [at(0), at(10)]); go("moving", ks); go("picture", [at(0), at(3)], (1.0, 2.5))
    if os.environ.get("JOB_MOVEPIC"): go("movepic", ks, tuple(ks[-1]["seconds"] * q for q in (.3, .6, .95)))
    gpu_use("while the editor draws, camera still"); cpu_record(m, f"{sc}-{TAG}-still"); cpu_moving(m, f"{sc}-{TAG}-moving", ks, **where)

def phase_present(m):
    """How the window's present mode and compositor thread change the pace (A to D of present.sh): plain Sponza, 6 s still and 6 s moving without the profiler, pictures, then a recording still and (JOB_MOVEREC) one moving."""
    D = os.path.join(J, "present", TAG); A = ("seconds", "x", "y", "z", "yaw", "pitch"); v = (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572)
    say("SWITCHES", TAG, {k: os.environ.get(k) for k in ("GPUI_PRESENT_MODE", "WGPUI_COMPOSITOR_THREAD", "GPUI_DISABLE_VSYNC", "WGPU_DX12_USE_FRAME_LATENCY_WAITABLE_OBJECT")})
    ks = [{a: float(k[a]) for a in A} for k in json.load(open(os.path.join(J, "flights", "nave.json")))["keys"]]; cut = [k for k in ks if k["seconds"] < 6]; cut.append(next(k for k in ks if k["seconds"] >= 6))
    f = PROJECT + "/scene/intel_sponza.level"; m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\")); where = {"viewport": f}
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    m.call("level_editor_set_camera", **dict(zip(A[1:], v)), file_path=f); drawing(m, f); r = settle(m, 40, 90); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)]))
    real_picture(m, "present-" + TAG, **where); say("window", window_shot(PID, os.path.join(SHOTS, f"window-present-{TAG}.png")))
    covered("front" in TAG); gpu_use(TAG + " before the timed runs, viewport drawing")
    for n, keys in (("still", [dict(zip(A, (s, *v))) for s in (0.0, 6.0)]), ("moving", cut)):
        d = os.path.join(D, n); m.call("viewport_flight", timeout=700, folder=d, keys=keys, captures=[], settle_limit_seconds=15, timeout_seconds=300, **where)
        x = json.load(open(os.path.join(d, "flight.json"), encoding="utf-8")); F = x["frames"]; I = sorted(z["interval_ms"] for z in F); md = lambda k: round(st.median(z[k] for z in F if z[k]), 2)
        say("PACE", TAG, n, x["resolution"], "frames", len(F), "fps", round(1000 / st.mean(I), 1), "p50", round(st.median(I), 2), "p95", round(I[int(len(I) * .95)], 2), "worst", round(I[-1], 1), "over 25 ms", round(100 * sum(z > 25 for z in I) / len(I), 1), "%", "cpu", md("cpu_ms"), "gpu", md("gpu_ms"))
        if n == "moving": say("window", window_shot(PID, os.path.join(SHOTS, f"window-present-{TAG}-moved.png")))
    m.call("level_editor_set_camera", **dict(zip(A[1:], v)), file_path=f); time.sleep(2); gpu_use(TAG + " after the timed runs, viewport drawing"); cpu_record(m, f"present-{TAG}-still")
    if os.environ.get("JOB_MOVEREC"): cpu_moving(m, f"present-{TAG}-moving", ks, **where)
    if os.environ.get("JOB_EXTRA"):  # the coordinator's two extra runs, still camera, settings in memory only: fewer finish threads, then longer pieces, then the defaults again
        put = lambda k, x: say("SETTING", json.dumps(m.call("level_editor_set_session_setting", owner="rendering", key=k, value=x, file_path=f)))
        try:
            for n, w, b in (("w4", "4", "100"), ("b400", "8", "400"), ("b40", "8", "40"), ("def", "8", "100")):
                put("encode_workers", w); put("finish_segment_budget_us", b); time.sleep(4); d = os.path.join(D, n)
                m.call("viewport_flight", timeout=700, folder=d, keys=[dict(zip(A, (s, *v))) for s in (0.0, 6.0)], captures=[], settle_limit_seconds=15, timeout_seconds=300, **where)
                F = json.load(open(os.path.join(d, "flight.json"), encoding="utf-8"))["frames"]; I = [z["interval_ms"] for z in F]; say("PACE", TAG, n, "frames", len(F), "fps", round(1000 / st.mean(I), 1), "p50", round(st.median(I), 2), "cpu", round(st.median(z["cpu_ms"] for z in F if z["cpu_ms"]), 2), "gpu", round(st.median(z["gpu_ms"] for z in F if z["gpu_ms"]), 2))
                cpu_record(m, f"present-{TAG}-{n}")
        finally: put("encode_workers", "8"); put("finish_segment_budget_us", "100")

def close_window(h):
    """WM_CLOSE to one window of my own editor, as its close button sends it."""
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32"); u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]; u.PostMessageW(h, 0x10, 0, 0)

def phase_closing(m):
    """How long the editor takes to end after WM_CLOSE to its main window; a question it asks first is pictured."""
    big = max(windows_of(PID), key=lambda v: v[2] * v[3]); say("windows before closing", windows_of(PID)); t = time.time(); close_window(big[0]); asked = False
    while running(PID) and time.time() - t < 60:
        time.sleep(.05)
        if not asked and time.time() - t > 5: asked = True; say("still there after 5 s", windows_of(PID), window_shot(PID, os.path.join(SHOTS, f"closing-{TAG}.png")))
    say("CLOSING", TAG, "ended" if not running(PID) else "NOT ended", "after", round(time.time() - t, 2), "s")

def phase_window(m):
    """Window changes by messages only, never the mouse or keyboard: 21 sizes, minimize and restore twice, a second window opened and closed, then closing."""
    import ctypes
    u = ctypes.WinDLL("user32"); f = PROJECT + "/scene/intel_sponza.level"; A = ("x", "y", "z", "yaw", "pitch"); v = (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572); where = {"viewport": f}
    m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\"))
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    m.call("level_editor_set_camera", **dict(zip(A, v)), file_path=f); drawing(m, f); time.sleep(20); big_ = lambda p: viewport(p) or max(p["runtimes"], key=lambda x: (x.get("output_width") or 0) * (x.get("output_height") or 0), default={}); read = lambda ms=500: (lambda x: {k: x.get(k) for k in ("fps", "frames", "gpu_ms", "output_width", "output_height")})(big_(perf(m, ms)))
    def follow(what, want=None): # until the viewport draws again (at that size), 30 s at most
        a = time.time(); x = {}; seen = []; n0 = None
        while time.time() - a < 30:
            try: x = read(120)
            except Exception as e: x = {"error": str(e)[:120]}
            z = (x.get("output_width"), x.get("output_height")); seen += [(round(time.time() - a, 1), z)] if not seen or seen[-1][1] != z else []
            n0 = x.get("frames") if n0 is None else n0; draws = x.get("fps") or (n0 is not None and (x.get("frames") or 0) > n0)   # in free7 an empty rate may be only a failed reading: then the frame count tells
            if draws and (want is None or abs(z[0] - want[0]) + abs(z[1] - want[1]) < 4): break
        say("FOLLOWS", TAG, what, round(time.time() - a, 2), "s", x, "sizes seen", seen); return z
    covered(); W0 = window_size(PID); V0 = follow("start"); say("WINDOW start", W0, read()); shot = lambda n: (say("window", n, window_shot(PID, os.path.join(SHOTS, f"window-{TAG}-{n}.png"))), view_shot(m, f"window-{TAG}-{n}-view", f))
    Z = [(1500, 950), (1100, 800), (1900, 1100), (900, 700), (1700, 1000), (2400, 1300), (1300, 1200)]
    for i in range(21):
        t = time.time(); window_size(PID, *Z[i % 7]); time.sleep(.15 if i < 14 else 1.0); a = time.time()
        try: say("RESIZE", i, Z[i % 7], window_size(PID), read(), "answer s", round(time.time() - a, 2))
        except Exception as e: say("RESIZE ERROR", i, str(e)[:300])
    shot("small"); follow("the last small size", (896, 995)); window_size(PID, *W0); time.sleep(3); say("back", window_size(PID), read()); shot("resized-3s"); follow("back at the first size, after 3 s more", V0); time.sleep(3); shot("resized"); big = max(windows_of(PID), key=lambda x: x[2] * x[3])[0]
    for i in range(2):
        u.ShowWindow(big, 7); time.sleep(4)
        try: say("MINIMIZED", bool(u.IsIconic(big)), read())
        except Exception as e: say("MINIMIZED", bool(u.IsIconic(big)), "reading:", str(e)[:200])
        u.ShowWindow(big, 4); follow("restored"); say("RESTORED", not u.IsIconic(big), window_size(PID))
    time.sleep(3); shot("restored"); old = {x[0] for x in windows_of(PID)}; h = window_size(PID)[1]
    for x in (709, 772, 646, 585):  # the status bar's icons, a click sent to that window only
        post_click(big, x, h - 26); time.sleep(5); more = [y for y in windows_of(PID) if y[0] not in old]; say("SECOND WINDOW after a click at", x, more)
        if more: break
    if more:
        try: say("with two windows", read())
        except Exception as e: say("with two windows, reading:", str(e)[:200])
        window_shot(PID, os.path.join(SHOTS, f"window-{TAG}-two.png")); t = time.time(); close_window(more[0][0])
        while time.time() - t < 20 and any(y[0] == more[0][0] for y in windows_of(PID)): time.sleep(.05)
        say("SECOND WINDOW closed", not any(y[0] == more[0][0] for y in windows_of(PID)), "after", round(time.time() - t, 2), "s", read())
    shot("end")
    if os.environ.get("JOB_PLAY"):
        try: play_once(m, f, "window-" + TAG)
        except Exception as e: say("PLAY ERROR", str(e)[:400])
        follow("after Play")
    say("alive", running(PID), memory(PID)); phase_closing(m)

def covered(front=False):
    """How much of this editor's window other windows cover (PULSAR_BACKGROUND_WINDOWS puts it behind all of them). front: lays my own window over them without activating it, only when nobody has used the laptop for ten minutes."""
    ask = lambda: subprocess.run([sys.executable, os.path.join(J, "zorder.py"), str(PID)], capture_output=True, text=True).stdout.strip(); a = ask(); say("COVERED", TAG, a)
    if front:
        import ctypes as c, ctypes.wintypes as w
        idle = re.search(r"keyboard for (\d+) s", a)
        if not idle or int(idle[1]) < 60: raise RuntimeError("somebody uses the laptop: my window stays behind the others")
        u = c.windll.user32; u.SetWindowPos.argtypes = [w.HWND, w.HWND] + [c.c_int] * 4 + [w.UINT]; h = main_window(PID)
        say("FRONT", TAG, bool(u.SetWindowPos(h, w.HWND(-1), 0, 0, 0, 0, 0x13))); time.sleep(3); say("COVERED", TAG, ask())

def main_window(pid):
    import ctypes as c, ctypes.wintypes as w
    u = c.windll.user32; best = [0, None]
    def each(h, _):
        p = w.DWORD(); u.GetWindowThreadProcessId(h, c.byref(p)); r = w.RECT(); u.GetWindowRect(h, c.byref(r)); a = (r.right - r.left) * (r.bottom - r.top)
        if p.value == pid and u.IsWindowVisible(h) and a > best[0]: best[:] = [a, h]
        return True
    u.EnumWindows(c.WINFUNCTYPE(c.c_bool, w.HWND, w.LPARAM)(each), 0); return best[1]

def phase_dark(m):
    """Plain Sponza's hall of the timed runs, camera still: the picture 5, 30 and 90 s after the view has settled with its mean brightness, GI's passes and counts, and the sun, sky and settings as this editor reads them."""
    import hashlib
    A = ("x", "y", "z", "yaw", "pitch"); v = (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572); f = PROJECT + "/scene/intel_sponza.level"; m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\"))
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    m.call("level_editor_set_camera", **dict(zip(A, v)), file_path=f); drawing(m, f)
    say("SAME", TAG, "level", hashlib.sha256(open(f, "rb").read()).hexdigest()[:16], "project settings", hashlib.sha256(b"".join(open(p, "rb").read() for p in sorted(__import__("glob").glob(PROJECT + "/.pulsar/project/*.toml")))).hexdigest()[:16])
    try:
        say("CAMERA", TAG, json.dumps(m.call("level_editor_get_camera", file_path=f))[:600])
        say("SKY", TAG, json.dumps(m.call("level_editor_get_components", id="object_1711", file_path=f), sort_keys=True))
    except Exception as x: say("READ BACK failed", TAG, str(x)[:300])
    try: say("BOUNCED LIGHT", TAG, json.dumps(m.call("level_editor_set_session_setting", owner="transparency", key="bounced_light", value="true"))[:400])
    except Exception as x: say("READ BACK failed", TAG, str(x)[:300])
    t0 = time.time(); last = None; n = 0
    while time.time() - t0 < 90 and n < 5: # settled: the GPU time within 6 % over five seconds, no loads
        g = viewport(perf(m, 1000))["gpu_ms"] or 0; n = n + 1 if last and abs(g - last) < .06 * last else 0; last = g
    t0 = time.time(); say("SETTLED", TAG, n >= 5, last)
    for w in (5, 30, "direct", "bounced", 90):
        if w in ("direct", "bounced"): m.call("level_editor_set_debug_view", mode=22 if w == "direct" else 23, file_path=f); time.sleep(6)
        else: m.call("level_editor_set_debug_view", mode=0, file_path=f); time.sleep(max(0, w - (time.time() - t0)))
        p = os.path.join(SHOTS, f"dark-{TAG}-{w}.png"); m.call("viewport_screenshot", path=p, timeout_seconds=60, viewport=f); q = perf(m, 500)
        r = subprocess.run([sys.executable, os.path.join(J, "picstat.py"), p, "rgb"], capture_output=True, text=True).stdout.strip()
        say("BRIGHT", TAG, w, r, "fps", viewport(q)["fps"], "gpu", viewport(q)["gpu_ms"], {x["stat"]: x["value"] for x in q["stats"] if re.search("gi|probe|rays|exposure|light", x["stat"])}, {x["pass"]: x["gpu_ms"] for x in q["passes"] if re.search("(?i)^gi|radiance|rays gi|direct|lightsample|sky|exposure", x["pass"]) and (x["gpu_ms"] or 0) > .01})
    try: say("PROBLEMS", TAG, json.dumps(m.call("problems_list"))[:3000])
    except Exception as x: say("PROBLEMS cannot be read", TAG, str(x)[:200])

def phase_air(m):
    """The air in motion, for editors without viewport_flight: the camera moves along the stored path by level_editor_set_camera about 60 times a second in a thread of its own; the live window is pictured four times on the way (two pairs half a second apart) and once at rest at the end. JOB_SCENE planet or curtains."""
    sc = os.environ["JOB_SCENE"]; A = ("x", "y", "z", "yaw", "pitch"); ks = json.load(open(os.path.join(J, "flights", {"planet": "planet_low", "curtains": "nave"}[sc] + ".json")))["keys"]; where = {}
    if sc == "curtains":
        f = PROJECT + "/scene/intel_sponza_curtains.level"; m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); say("open", m.call("editor_open_file", path=f.replace("/", "\\"))); where = {"file_path": f}
        for i in range(180):
            try: m.call("level_editor_get_camera", file_path=f); break
            except Exception as e:
                if i % 30 == 0: say("waiting:", str(e)[:200])
                time.sleep(1)
    def at(t):
        a = next((k for k in reversed(ks) if k["seconds"] <= t), ks[0]); b = next((k for k in ks if k["seconds"] > t), ks[-1]); q = 0 if b is a or b["seconds"] == a["seconds"] else min(1, (t - a["seconds"]) / (b["seconds"] - a["seconds"]))
        return {n: float(a[n] + (b[n] - a[n]) * q) for n in A}
    m.call("level_editor_set_camera", **at(0), **where); drawing(m, where.get("file_path")); r = settle(m, 60, 240); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)])); real_picture(m, f"air-{sc}-{TAG}", **where)
    end = float(ks[-1]["seconds"]); t0 = time.time(); steps = []; bad = []
    def move():
        c = Mcp(m.url, m.token)
        while (t := time.time() - t0) < end:
            try: c.call("level_editor_set_camera", **at(t), **where); steps.append(t)
            except Exception as e: bad.append(str(e)[:200]); break
            time.sleep(max(0, 1 / 60 - (time.time() - t0 - t)))
    th = threading.Thread(target=move); th.start()
    for i, t in enumerate((end * .4, end * .4 + .5, end * .75, end * .75 + .5)):
        time.sleep(max(0, t0 + t - time.time())); say("moving", i, round(time.time() - t0, 2), window_shot(PID, os.path.join(SHOTS, f"air-{sc}-{TAG}-moving{i}.png")))
    p = perf(m, 500); th.join(); say("AIR", sc, TAG, "camera steps", len(steps), "in", round(end, 1), "s", bad, summary([p]), {x["stat"]: x["value"] for x in p["stats"] if x["stat"] in ("gi.probes.asleep", "rays.gi")}, "fog", {x["pass"]: x["gpu_ms"] for x in p["passes"] if "Fog" in x["pass"]})
    r = settle(m, 20, 120); say("rest", window_shot(PID, os.path.join(SHOTS, f"air-{sc}-{TAG}-rest.png")))

def phase_eyeapi(m):
    """Voxel planet at eye height, camera still, for one graphics API against the other: 60 half-second readings after the picture rests: every pass, whole frame, ray counters."""
    gpu_use("before settling"); m.call("level_editor_set_camera", x=0.0, y=6371169.0, z=0.0, yaw=0.0, pitch=-0.08); r = settle(m, 60, 240); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)]))
    real_picture(m, "eyeapi-" + TAG); reads = [perf(m, 500) for _ in range(60)]; P, S = {}, {}
    for p in reads:
        for x in p["passes"]: P.setdefault(x["pass"], []).append(x["gpu_ms"] or 0)
        for x in p["stats"]: S.setdefault(x["stat"], []).append(x["value"])
    out = {"passes": {k: [round(st.median(v), 3), round(min(v), 3), round(sorted(v)[int(len(v) * .95)], 3)] for k, v in P.items()}, "gpu_ms": [viewport(p)["gpu_ms"] for p in reads], "cpu_ms": [viewport(p)["cpu_ms"] for p in reads], "fps": [viewport(p)["fps"] for p in reads], "stats": {k: st.median(v) for k, v in S.items()}, "summary": summary([reads[-1]])}
    save(f"eyeapi-{TAG}.json", out); say("EYE", TAG, out["summary"], "gpu median", st.median(out["gpu_ms"]), "fps", st.median(out["fps"])); say("PASSES", sorted(((k, v[0]) for k, v in out["passes"].items() if v[0] >= .05), key=lambda x: -x[1])); look(m, "eyeapi")

def window_size(pid, W=None, H=None):
    """The editor's largest window, given a new size without bringing it forward; its size afterwards."""
    import ctypes
    from ctypes import wintypes as w
    u = ctypes.WinDLL("user32"); best = [0, None]
    @ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def each(h, _):
        q = w.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(q)); r = w.RECT(); u.GetWindowRect(h, ctypes.byref(r)); a = (r.right - r.left) * (r.bottom - r.top)
        if q.value == pid and u.IsWindowVisible(h) and a > best[0]: best[:] = [a, h]
        return True
    u.EnumWindows(each, 0); h = best[1]
    if not h: return None
    if W: u.SetWindowPos(w.HWND(h), None, 0, 0, W, H, 0x0002 | 0x0004 | 0x0010 | 0x4000)  # no move, no z-order, no activate, asynchronous
    r = w.RECT(); u.GetWindowRect(w.HWND(h), ctypes.byref(r)); return r.right - r.left, r.bottom - r.top

def running(pid):
    import ctypes
    k = ctypes.WinDLL("kernel32"); k.OpenProcess.restype = ctypes.c_void_p; k.GetExitCodeProcess.argtypes = [ctypes.c_void_p, ctypes.c_void_p]; k.CloseHandle.argtypes = [ctypes.c_void_p]
    h = k.OpenProcess(0x1000, False, pid)
    if not h: return False
    c = ctypes.c_ulong(); k.GetExitCodeProcess(h, ctypes.byref(c)); k.CloseHandle(h); return c.value == 259

def memory(pid):
    """The program's private memory and working set in MB."""
    import ctypes
    from ctypes import wintypes as w
    class C(ctypes.Structure): _fields_ = [("cb", w.DWORD), ("faults", w.DWORD)] + [(n, ctypes.c_size_t) for n in ("peak_ws", "ws", "ppp", "pp", "pnp", "np", "pagefile", "peak_pagefile", "private")]
    k = ctypes.WinDLL("kernel32"); k.OpenProcess.restype = ctypes.c_void_p; k.CloseHandle.argtypes = [ctypes.c_void_p]; k.K32GetProcessMemoryInfo.argtypes = [ctypes.c_void_p, ctypes.c_void_p, w.DWORD]
    h = k.OpenProcess(0x1000, False, pid); c = C(); c.cb = ctypes.sizeof(c)
    if not h: return None
    ok = k.K32GetProcessMemoryInfo(h, ctypes.byref(c), c.cb); k.CloseHandle(h); return (c.private >> 20, c.ws >> 20) if ok else None

def onlevel(m, f, tool, **a):
    """A level tool for level f while several are open: with its path, or through the tool that hands the path on."""
    try: return m.call(tool, file_path=f, **a)
    except Exception as e: first = e
    try: return m.call("call_plugin_tool", file_path=f, tool_name=tool, args=a)
    except Exception as e: raise RuntimeError(f"{first} || through call_plugin_tool: {e}")

def read_all(m):
    try: return [{k: x.get(k) for k in ("label", "fps", "frames", "gpu_ms", "output_width", "output_height")} for x in perf(m, 1000)["runtimes"]]
    except Exception as e: return str(e)[:200]

def phase_playback(m):
    """Plain Sponza, Play and Stop twice: how long after Stop the level's own viewport draws the level again (its GPU time is back over 1 ms), 90 s at most."""
    f = PROJECT + "/scene/intel_sponza.level"; A = ("x", "y", "z", "yaw", "pitch"); v = (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572)
    m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\"))
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    m.call("level_editor_set_camera", **dict(zip(A, v)), file_path=f); drawing(m, f); time.sleep(20); say("before", read_all(m))
    for n in (1, 2):
        a = time.time(); onlevel(m, f, "level_editor_play_control", action="play"); ran = False
        while time.time() - a < 60 and not ran: ran = bool((onlevel(m, f, "level_editor_query_scene").get("play") or {}).get("running")); time.sleep(.1)
        say("PLAYBACK", TAG, n, "running" if ran else "NOT RUNNING", "after", round(time.time() - a, 1), "s"); time.sleep(12); view_shot(m, f"playback-{TAG}-{n}-game", f, camera="play")
        onlevel(m, f, "level_editor_play_control", action="stop"); a = time.time(); back = None; seen = []; busy = 0
        while time.time() - a < 90 and not back:
            x = viewport(perf(m, 250)) or {}; g = x.get("gpu_ms") or 0; t = round(time.time() - a, 1); seen.append((t, x.get("fps"), g)); busy = max(busy, x.get("fps") or 0) if g <= 1 and t > 1 else busy; back = t if g > 1 and x.get("fps") else None
        say("PLAYBACK", TAG, n, "the level is drawn again after", back, "s; building screen, highest fps after the first second", busy, seen); time.sleep(5); view_shot(m, f"playback-{TAG}-{n}-after", f); say("then", read_all(m))
    phase_closing(m)

def view_shot(m, name, f, **more):
    """The viewport as the renderer drew it: a picture of the window is black on Vulkan."""
    try: m.call("viewport_screenshot", path=os.path.join(SHOTS, name + ".png"), timeout_seconds=60, viewport=f, **more); say("view", name, "written")
    except Exception as e: say("view", name, "FAILED", str(e)[:300])

def play_once(m, f, tag, wait=240):
    """Play on level f until the game runs, 20 s of it, a picture, stop. True if it ran."""
    a = time.time(); ran = False; last = None; onlevel(m, f, "level_editor_play_control", action="play")
    while time.time() - a < wait and running(PID):
        q = onlevel(m, f, "level_editor_query_scene"); p = (q.get("play") or (q.get("result") or {}).get("play") or {})
        if p != last: say("PLAY STATE", tag, round(time.time() - a, 1), json.dumps(p)[:300]); last = p
        if p.get("last_error"): break
        if p.get("running"): ran = True; break
        if time.time() - a > 30 and not p.get("building"): break # a refused build leaves no error here, only in the log
        time.sleep(.5)
    say("PLAY", tag, "ran" if ran else "did not run", "after", round(time.time() - a, 1), "s")
    if ran:
        time.sleep(20); say("window", "playing", window_shot(PID, os.path.join(SHOTS, f"play-{tag}.png"))); view_shot(m, f"play-{tag}-view", f, camera="play"); say("while playing", read_all(m)); onlevel(m, f, "level_editor_play_control", action="stop"); time.sleep(5); say("window", "stopped", window_shot(PID, os.path.join(SHOTS, f"play-{tag}-stopped.png")))
    return ran

def frames_drawn(p): return sum(x.get("frames") or 0 for x in p["runtimes"])

def phase_pace(m):
    """Plain Sponza, one build against another, only with tools every build has (main has no viewport_flight): still, then the camera moved about 60 times a second by level_editor_set_camera along the stored nave; 20 half-second readings each, then a 6 s recording of each."""
    A = ("x", "y", "z", "yaw", "pitch"); desert = os.environ.get("JOB_SCENE") == "desert"; planet = desert or os.environ.get("JOB_SCENE") == "planet"; v = (0.0, 6371169.0, 0.0, 0.0, -0.08) if planet else (-2.7, 1.7, -2.45, 0.0, 0.0) if os.environ.get("JOB_SCENE") in ("curtains", "lens") else (2.398584886188192, 1.7, -0.4, 1.571, 0.012847483158111572); ks = json.load(open(os.path.join(J, "flights", ("planet_low" if planet else "nave") + ".json")))["keys"]; f = PROJECT + ("/" + os.environ["JOB_LEVEL"] if planet else "/scene/intel_sponza_bench.level" if os.environ.get("JOB_SCENE") == "lit" else "/scene/intel_sponza_curtains.level" if os.environ.get("JOB_SCENE") == "curtains" else "/scene/intel_sponza_lens.level" if os.environ.get("JOB_SCENE") == "lens" else "/scene/intel_sponza.level")
    m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\"))
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    if os.environ.get("JOB_DIRECT"): time.sleep(5); say("DIRECT", TAG, json.dumps(m.call("level_editor_set_session_setting", owner="direct", key="quality", value=os.environ["JOB_DIRECT"], file_path=f))[:300]) # the editor's Direct Lighting Method, in memory only
    if desert: # the level's own start camera; moving: half a turn in 20 s while it rises 40 m
        time.sleep(5); c = m.call("level_editor_get_camera", file_path=f); c = c.get("camera", c) if isinstance(c, dict) else c; v = tuple(float(c[n]) if n in c else float(c["position"][i]) for i, n in enumerate(A)); l = sum(x * x for x in v[:3]) ** 0.5; ks = [{"seconds": 0, **dict(zip(A, v))}, {"seconds": 20, **dict(zip(A, [x * (1 + 40 / l) for x in v[:3]] + [v[3] + 3.14, v[4]]))}]; say("desert camera", v)
    home = dict(zip(A, v)); m.call("level_editor_set_camera", **home, file_path=f); drawing(m, f); r = settle(m, 40, 90); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)]))
    real_picture(m, "pace-" + TAG, viewport=f); say("window", window_shot(PID, os.path.join(SHOTS, f"window-pace-{TAG}.png"))); covered("front" in TAG); gpu_use(TAG + " before the timed runs, viewport drawing"); end = float(ks[-1]["seconds"]); out = {}
    def at(t):
        a = next((k for k in reversed(ks) if k["seconds"] <= t), ks[0]); b = next((k for k in ks if k["seconds"] > t), ks[-1]); q = 0 if b is a or b["seconds"] == a["seconds"] else min(1, (t - a["seconds"]) / (b["seconds"] - a["seconds"])); return {n: float(a[n] + (b[n] - a[n]) * q) for n in A}
    class Walk:
        def __enter__(s):
            s.stop = threading.Event(); s.steps = 0; s.bad = []; s.t = time.time()
            def go():
                c = Mcp(m.url, m.token)
                while not s.stop.is_set():
                    t = time.time() - s.t; u = t % (2 * end)
                    try: c.call("level_editor_set_camera", **at(u if u < end else 2 * end - u), file_path=f); s.steps += 1
                    except Exception as e: s.bad.append(str(e)[:200]); time.sleep(.2)
                    time.sleep(max(0, 1 / 60 - (time.time() - s.t - t)))
            s.th = threading.Thread(target=go); s.th.start(); return s
        def __exit__(s, *x): s.stop.set(); s.th.join(); say("WALK", TAG, "camera steps", s.steps, "in", round(time.time() - s.t, 1), "s", s.bad[:3])
    def readings(leg):
        P = [perf(m, 500) for _ in range(20)]; V = [viewport(p) for p in P]; G = [x for x in V if x]; md = lambda k: round(st.median(x[k] for x in G if x.get(k)), 2)
        out[leg] = {"fps": [x["fps"] for x in G], "gpu_ms": [x["gpu_ms"] for x in G], "cpu_ms": [x["cpu_ms"] for x in G], "size": [G[0]["output_width"], G[0]["output_height"]], "empty": len(V) - len(G), **live_passes(P, G[-1]["label"])}
        say("PACE", TAG, leg, "fps", md("fps"), "gpu", md("gpu_ms"), "cpu", md("cpu_ms"), "size", out[leg]["size"], "empty readings", out[leg]["empty"])
    readings("still"); cpu_record(m, f"present-{TAG}-still")
    with Walk(): time.sleep(2); readings("moving")
    with Walk(): time.sleep(2); cpu_record(m, f"present-{TAG}-moving")
    m.call("level_editor_set_camera", **home, file_path=f); time.sleep(2); gpu_use(TAG + " after the timed runs, viewport drawing"); covered(); save(f"pace-{TAG}.json", out)

def phase_start(m):
    """One start: opens a Sponza level as the pair runs do, waits until it draws, leaves it open 30 s. Ends early if the editor is gone."""
    n = {"plain": "intel_sponza", "curtains": "intel_sponza_curtains"}[os.environ["JOB_SCENE"]]; f = f"{PROJECT}/scene/{n}.level"; v = {"plain": (2.398584886188192, 1.7, -0.4, 1.571, 0.0128), "curtains": (-2.7, 1.7, -2.45, 0.0, 0.0)}[os.environ["JOB_SCENE"]]
    m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); t = time.time(); m.call("editor_open_file", path=f.replace("/", "\\"))
    while running(PID) and time.time() - t < 180:
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    if not running(PID): say("START", TAG, "EDITOR GONE", round(time.time() - t, 1), "s after opening the level"); return
    m.call("level_editor_set_camera", **dict(zip(("x", "y", "z", "yaw", "pitch"), v)), file_path=f); drawing(m, f); shown = time.time(); a = frames_drawn(perf(m, 300))
    while running(PID) and time.time() - shown < 30: time.sleep(.5)
    if not running(PID): say("START", TAG, "EDITOR GONE", round(time.time() - shown, 1), "s after the level was shown"); return
    p = perf(m, 1000); w = window_shot(PID, os.path.join(SHOTS, f"start-{TAG}.png")); say("START", TAG, "alive", "shown", round(shown - t, 1), "s after opening, frames in 30 s", frames_drawn(p) - a, summary([p]), "picture", w)

def phase_safety(m):
    """At least JOB_SECONDS (900) of the editor at work: the camera moves all the time, the window changes size every 7 s, another level comes to the front every 100 s, Play starts and stops in between. Every reading, slow answer and error is noted; the log is searched by safety.sh."""
    S = float(os.environ.get("JOB_SECONDS", "900")); L = [PROJECT + "/scene/" + n + ".level" for n in ("intel_sponza", "intel_sponza_curtains", "intel_sponza_ivy")]; stop = threading.Event(); here = {"f": L[0], "play": False, "still": False}; grabs = []
    n = {"moves": 0, "resizes": 0, "level changes": 0, "plays": 0, "plays that ran": 0, "errors": []}; sizes, rows, slow = set(), [], []; mem = []; t0 = time.time(); el = lambda: round(time.time() - t0, 1)
    def bad(what, e): n["errors"].append([el(), what, str(e)[:300]]); say("ERROR", el(), what, str(e)[:300])
    def timed(what, f):
        a = time.time()
        try: return f()
        except Exception as e: bad(what, e)
        finally:
            if time.time() - a > 3: slow.append([round(a - t0, 1), what, round(time.time() - a, 1)])
    P = {"intel_sponza": (-8.0, 1.7, -0.4, 1.571), "intel_sponza_curtains": (-2.7, 1.7, -2.45, 0.0), "intel_sponza_ivy": (-8.0, 1.7, -0.4, 1.571)}
    def mover():
        import math; i, base, was = 0, None, None
        while not stop.is_set():
            f = here["f"]; q = time.time() - t0
            if here["still"]: time.sleep(.2); continue
            if f != was:
                base = P[os.path.basename(f)[:-6]]; was = f
                if base is None:
                    try: c = m.call("level_editor_get_camera", file_path=f); c = c.get("camera", c); base = tuple(float(c[k]) for k in ("x", "y", "z", "yaw"))
                    except Exception as e: was = None; time.sleep(1); continue
            try: m.call("level_editor_set_camera", x=base[0] + 5 * math.sin(q * .5), y=base[1] + .5 * math.sin(q * .3), z=base[2] + 1.0 * math.sin(q * .7), yaw=base[3] + 1.2 * math.sin(q * .4), pitch=.2 * math.sin(q * .25), file_path=f); n["moves"] += 1
            except Exception as e:
                if not here["play"]: bad("camera", e)
                time.sleep(1)
            time.sleep(.02)
    def reader():
        while not stop.is_set():
            a = time.time(); v = None
            p = None
            try: p = perf(m, 500); v = viewport(p)
            except Exception as e: bad("reading", e); time.sleep(1)
            if time.time() - a > 3: slow.append([round(a - t0, 1), "reading", round(time.time() - a, 1)])
            rows.append([el(), v and v["fps"], v and v["gpu_ms"], v and v.get("frame_ms"), p and frames_drawn(p), os.path.basename(here["f"]), here["play"]])
            if v: sizes.add((v["output_width"], v["output_height"]))
            time.sleep(.5)
    W0 = window_size(PID); say("window", W0); Z = [(1500, 950), (1100, 800), (1900, 1100), (900, 700), (1700, 1000), W0]
    def resizer():
        i = 0
        while not stop.wait(7):
            if here["still"]: continue
            window_size(PID, *Z[i % len(Z)]); i += 1; n["resizes"] += 1
        window_size(PID, *W0)
    def front(f):
        timed("open " + os.path.basename(f), lambda: m.call("editor_open_file", path=f.replace("/", "\\"))); e = time.time() + 240
        while time.time() < e:
            try: m.call("level_editor_get_camera", file_path=f); break
            except Exception: time.sleep(1)
        else: bad("level never answered", f)
        here["f"] = f; n["level changes"] += 1; say("in front", el(), os.path.basename(f), "last readings", rows[-2:])
    def visit(): # camera still, the window at its first size, settled 30 s, then five pictures of the live window for blocks.py (lost render-target writes)
        here["still"] = True; f = here["f"]; b = P[os.path.basename(f)[:-6]]
        try:
            time.sleep(.5); window_size(PID, *W0)
            if b: m.call("level_editor_set_camera", x=b[0], y=b[1], z=b[2], yaw=b[3], pitch=0.0, file_path=f)
            m.call("level_editor_set_keep_rendering", keep=True, file_path=f); time.sleep(30); d = os.path.join(SHOTS, "blocks-" + TAG); os.makedirs(d, exist_ok=True)
            for part in range(2):  # two places a level, five pictures at each
                if part and b: m.call("level_editor_set_camera", x=b[0] + 3.0, y=b[1], z=b[2], yaw=b[3] + 0.8, pitch=0.1, file_path=f)
                if part: time.sleep(12)
                g = len({x[:2] for x in grabs})
                for j in range(5):
                    window_shot(PID, os.path.join(d, f"{g:02}-{j}.png")); grabs.append(f"{g:02}-{j}"); time.sleep(.7)
            say("STILL PICTURES", el(), os.path.basename(f), "visit", g, "all", len(grabs))
        except Exception as e: bad("still pictures", e)
        finally: here["still"] = False
    front(L[0]); T = [threading.Thread(target=x) for x in (mover, reader, resizer)]; [x.start() for x in T]; i = 0
    try:
        while el() < S:
            time.sleep(45); f = here["f"]
            if not running(PID): bad("EDITOR GONE", "the program ended by itself"); break
            if i % 2 == 0:
                here["play"] = True; n["plays"] += 1; q = timed("play", lambda: play_once(m, f, f"safety-{TAG}-{n['plays']}")); n["plays that ran"] += bool(q); here["play"] = False; time.sleep(10)
            else: time.sleep(30)
            i += 1; front(L[i % len(L)]); time.sleep(3); q = memory(PID); mem.append((el(), os.path.basename(here["f"]), q)); say("MEMORY", mem[-1]); visit()
        time.sleep(5); look(m, "safety-end")
    finally: stop.set(); [x.join(30) for x in T]
    say("MEMORY MB (seconds, private, working set)", mem)
    n["editor alive at the end"] = running(PID); F = [r[1] for r in rows if r[1]]; none = [r[0] for r in rows if not r[1]]
    n["seconds"] = el(); save(f"safety-{TAG}.json", {"counts": n, "memory": mem, "slow": slow, "sizes": sorted(sizes), "rows": rows})
    say("SAFETY", TAG, json.dumps({k: v for k, v in n.items() if k != "errors"}), "errors", len(n["errors"]), "viewport sizes", len(sizes), sorted(sizes), "readings", len(rows), "without frames", len(none), "fps median", st.median(F) if F else None, "lowest", min(F) if F else None, "answers over 3 s", slow[:30])

def phase_lightswitch(m):
    """Plain Sponza, camera still in the nave: a point light of my own, put 5 m ahead, off until the probes rest, then switched on and off while another thread takes the window's picture. Views 22 direct, 23 indirect, 0 lit. The light is taken back with undo; nothing is saved."""
    global REFPOSES
    import hashlib
    kept, REFPOSES = REFPOSES, (("intel_sponza", "nave", (-8.0, 1.7, -0.4, 1.571, 0.0)),)
    D = os.path.join(J, "lightswitch", TAG); os.makedirs(D, exist_ok=True)
    def png(path, W, H, bgra):
        import struct, zlib
        rgb = bytearray(W * H * 3); rgb[0::3], rgb[1::3], rgb[2::3] = bgra[2::4], bgra[1::4], bgra[0::4]
        rows = b"".join(b"\0" + bytes(rgb[y * W * 3:(y + 1) * W * 3]) for y in range(H)); chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
        with open(path, "wb") as f: f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows, 3)) + chunk(b"IEND", b""))
    def crop():
        W, H, raw, ok = window_grab(PID); t = time.time(); x0, x1, y0, y1 = int(W * .3), int(W * .9), int(H * .3), int(H * .75)
        return t, x1 - x0, y1 - y0, b"".join(raw[(y * W + x0) * 4:(y * W + x1) * 4] for y in range(y0, y1)), ok
    thin = lambda c: [v for y in range(0, c[2], 8) for v in c[3][y * c[1] * 4 + 1:(y + 1) * c[1] * 4:32]]  # green of every eighth pixel
    def mean(n=5):
        t = [thin(crop()) for _ in range(n)]; return [sum(v) / n for v in zip(*t)]
    def gi():
        p = perf(m, 1000); return {r["stat"]: r["value"] for r in p["stats"] if r["stat"].startswith("gi.") and "bytes" not in r["stat"]}
    def work(name, view, f):
        sha = lambda: hashlib.sha256(open(f, "rb").read()).hexdigest()[:16]; was = sha(); made = None; out = {"cycles": []}
        steps = [0]
        def edit(tool, **k): steps[0] += 1; return m.call(tool, **k)
        flip = lambda on: edit("level_editor_set_component_enabled", id=i, class_name="LightComponent", enabled=on)
        power = lambda v: edit("level_editor_set_component_properties", id=i, class_name="LightComponent", properties={"intensity.intensity": v})
        try:
            made = edit("level_editor_spawn_object", name="switch test light", position=[-3.0, 3.0, -0.4], components=[{"class_name": "LightComponent", "properties": {"general.light_type": "Point", "intensity.intensity": 1000.0, "attenuation.range": 30.0}}])
            i = made.get("id") or made.get("object_id") or (made.get("object") or {}).get("id"); say("light", i, json.dumps(made)[:300]); m.call("level_editor_select_object"); say("components", json.dumps(m.call("level_editor_get_components", id=i))[:500])
            m.call("level_editor_set_debug_view", mode=23, file_path=f); flip(False); time.sleep(20); off = mean(); lm = 1000.0
            while True:
                power(lm); flip(True); time.sleep(12); on = mean(); d = sum(b - a for a, b in zip(off, on)) / len(on); full = sum(v > 250 for v in on) / len(on); say("indirect light with", lm, "lumens: brighter by", round(d, 2), "of 255, share at full white", round(full, 3)); flip(False); time.sleep(12)
                if d >= 10 or lm > 1e7: break
                lm *= 6
            out["lumens"] = lm
            for mode, n, times in ((22, "direct", 1), (23, "indirect", 3), (0, "lit", 2)):
                m.call("level_editor_set_debug_view", mode=mode, file_path=f); time.sleep(25)
                for c in range(times):
                    for on in (True, False):
                        start = gi(); before = mean(); got, stop = [], threading.Event()
                        def watch():
                            while not stop.is_set(): got.append(crop())
                        th = threading.Thread(target=watch); th.start(); time.sleep(.5); t0 = time.time(); flip(on); t1 = time.time(); time.sleep(8); stop.set(); th.join(); time.sleep(17); after = mean(); end = gi()
                        w = [b - a for a, b in zip(before, after)]; q = sum(v * v for v in w) or 1; rows = [(round(g[0] - t0, 3), round(sum(x * (p - a) for x, p, a in zip(w, thin(g), before)) / q, 3)) for g in got]
                        first = next((r[0] for r in rows if r[0] > 0 and r[1] > .05), None); reach = {s: next((r[0] for k, r in enumerate(rows) if r[0] > 0 and all(x[1] >= s for x in rows[k:k + 3])), None) for s in (.5, .8, .9, .95)}
                        say("SWITCH", n, "on" if on else "off", c + 1, "call took", round(t1 - t0, 3), "s; first change after", first, "; share of the whole change reached (s)", reach, "; at 0.1/0.5/1/3 s after the first change", [min(rows, key=lambda r: abs(r[0] - (first or 0) - s))[1] for s in (.1, .5, 1, 3)], "; mean change", round(sum(w) / len(w), 2), "; asleep before/after", {k: (v, end.get(k)) for k, v in start.items() if "asleep" in k}, "; pictures a second", round(len(got) / 8.5, 1))
                        out["cycles"].append({"view": n, "on": on, "cycle": c, "call": t1 - t0, "first": first, "reach": reach, "rows": rows, "gi_before": start, "gi_after": end})
                        if c == 0:
                            for s in (-.2, .1, .5, 1, 3, 7):
                                g = min(got, key=lambda g: abs(g[0] - t0 - ((first or 0) + s if s > 0 else s))); png(os.path.join(D, f"{n}-{'on' if on else 'off'}-{'before' if s < 0 else s}.png"), g[1], g[2], g[3])
                            g = crop(); png(os.path.join(D, f"{n}-{'on' if on else 'off'}-end.png"), g[1], g[2], g[3])
        finally:
            save(f"lightswitch-{TAG}.json", out)
            try: say("taken back", steps[0], "edits:", json.dumps(m.call("level_editor_undo", steps=steps[0]))[:200])
            except Exception as e: say("undo FAILED", str(e)[:200])
            say("level file unchanged", sha() == was)
    try: at_reference_poses(m, work)
    finally: REFPOSES = kept

def phase_problems(m):
    """The Problems panel's entry about ray queries. Lists it over MCP and opens the panel; then takes lines from problems-clicks.txt ("click <words in the window's title or *> <x> <y>", "shot", "end") for at most 8 minutes and photographs every window after each."""
    r = m.call("problems_list"); save(f"problems-{TAG}.json", r); t = json.dumps(r); say("problems_list has the entry:", "ray tracing" in t, t[max(0, t.find("ray tracing") - 300):][:1500] if "ray tracing" in t else t[:1500])
    f = os.path.join(J, "problems-clicks.txt"); open(f, "w").close(); n = 0
    def shots():
        nonlocal n
        n += 1
        for i, (h, title, W, H) in enumerate(windows_of(PID)): say("window", n, i, repr(title), W, H, window_shot(PID, os.path.join(SHOTS, f"problems-{n}-{i}.png"), h))
    big = max(windows_of(PID), key=lambda v: v[2] * v[3]); post_click(big[0], 216, big[3] - 16); time.sleep(4); shots(); say("READY for clicks")
    done, end = 0, time.time() + 480
    while time.time() < end:
        lines = open(f).read().splitlines()
        if len(lines) <= done: time.sleep(1); continue
        c = lines[done].split(); done += 1; say("line", c)
        if not c or c[0] == "end": break
        if c[0] == "click":
            hit = [v for v in windows_of(PID) if c[1] == "*" or c[1].lower() in v[1].lower()]
            if not hit: say("no such window"); continue
            post_click(max(hit, key=lambda v: v[2] * v[3])[0] if c[1] == "*" else hit[0][0], int(c[2]), int(c[3])); time.sleep(4)
        shots()

def phase_bloom(m):
    """Not timed: the same view in the editor's viewport and in the game Play runs, from the level's own camera and up at the sun. JOB_TAG says bloom on or off (the project's graphics.toml)."""
    r = settle(m, 45, 240); say("level drawn", r["seconds"], r["stable"], summary([perf(m, 1000)]))
    for n, v in (("level", None), ("sun", (-8.0, 1.7, -0.4, 1.571, 1.5))):
        if v: m.call("level_editor_set_camera", x=v[0], y=v[1], z=v[2], yaw=v[3], pitch=v[4]); settle(m, 20, 90)
        say(n, "editor camera", m.call("level_editor_get_camera")); at = lambda w: os.path.join(SHOTS, f"bloom-{TAG}-{n}-{w}.png")
        try: say("editor picture", json.dumps(m.call("viewport_screenshot", path=at("editor"), timeout_seconds=120))[:600])
        except Exception as e: say("editor picture FAILED", str(e)[:400])
        say("editor window", window_shot(PID, at("editor-window"))); before = perf(m, 1000)["runtimes"]
        play_camera(True); t = time.time(); m.call("level_editor_play_control", action="play")
        while time.time() - t < 180:
            p = m.call("level_editor_query_scene")["play"]
            if p["last_error"]: say("PLAY FAILED", p["last_error"]); return
            if p["running"]: break
            time.sleep(0.5)
        say("game runs after", round(time.time() - t, 1), json.dumps(p)[:400]); play_camera(); time.sleep(45)  # meshes, light and history settle
        for w in ("game", "game-again"):
            try: say(w, json.dumps(m.call("viewport_screenshot", camera="play", path=at(w), timeout_seconds=60))[:600])
            except Exception as e: say(w, "FAILED", str(e)[:400])
            time.sleep(10)
        say("game window", window_shot(PID, at("game-window"))); after = perf(m, 1000)["runtimes"]
        save(f"bloom-{TAG}-{n}.json", {"editor": before, "game": after}); say("runtimes", [(x["label"], x.get("fps"), x.get("internal_width"), x.get("internal_height"), x.get("output_width"), x.get("output_height"), x.get("upscaling")) for x in before], "->", [(x["label"], x.get("fps"), x.get("internal_width"), x.get("internal_height"), x.get("output_width"), x.get("output_height"), x.get("upscaling")) for x in after])
        m.call("level_editor_play_control", action="stop"); time.sleep(8); say("after stop", json.dumps(m.call("level_editor_query_scene")["play"])[:300])

def phase_close(m): phase_sponza(m, ("intel_sponza_day", "intel_sponza_curtains"), ("nave-00", "nave-02", "nave-02b", "nave-03", "nave-04b", "nave-05", "nave-05b", "nave-06", "nave-07b", "nave-08", "nave-08b", "nave-11", "aisle-00", "aisle-02"), "2-")

def phase_sponza(m, levels=("intel_sponza", "intel_sponza_curtains"), only=None, tag=""):
    """Not timed: opens the levels in tabs of their own and photographs every pose. The project's own start level is left as it is."""
    for level in levels:
        f = PROJECT + "/scene/" + level + ".level"; say("open", m.call("editor_open_file", path=f.replace("/", "\\")))
        for i in range(120):
            try: cam = m.call("level_editor_get_camera", file_path=f); break
            except Exception as e:
                if i % 20 == 0: say("waiting:", str(e)[:200])
                time.sleep(1)
        say(level, "camera", cam)
        try: m.call("level_editor_set_keep_rendering", keep=True, file_path=f)
        except Exception as e: say("keep rendering:", str(e)[:200])
        put = lambda v: m.call("level_editor_set_camera", x=v[0], y=v[1], z=v[2], yaw=v[3], pitch=v[4], file_path=f)
        SPONZA = on_paths(); put(SPONZA[0][1]); r = settle(m, 40, 150); say("loaded", r["seconds"], r["stable"], r["readings"][-1])
        for k, v in SPONZA:
            if only and k not in only: continue
            put(v); time.sleep(4); c = m.call("level_editor_get_camera", file_path=f)
            r = m.call("viewport_screenshot", path=os.path.join(SHOTS, f"{tag}{level}-{k}.png"), width=960, height=540, timeout_seconds=120, viewport=f)
            say(level, k, v, "at", c, {k: r.get(k) for k in ("path", "viewport", "level", "camera", "settled") if k in r})

def size_window(want=(2093, 1217)):
    """The window's size is stored before display scaling, so another screen gives another viewport. Asks for one size on any screen;
    the panels take 404 x 204 of it. Writes into the project copy's layout.json."""
    import ctypes
    from ctypes import wintypes as w
    try: ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
    except OSError: pass
    u = ctypes.WinDLL("user32"); u.MonitorFromPoint.restype = ctypes.c_void_p; x, y, r = w.UINT(), w.UINT(), w.RECT()
    ctypes.WinDLL("shcore").GetDpiForMonitor(ctypes.c_void_p(u.MonitorFromPoint(w.POINT(0, 0), 1)), 0, ctypes.byref(x), ctypes.byref(y))
    u.SystemParametersInfoW(0x30, 0, ctypes.byref(r), 0); scale = x.value / 96
    size = (min(want[0] / scale + 404, (r.right - r.left) / scale), min(want[1] / scale + 204, (r.bottom - r.top) / scale))
    f = os.path.join(PROJECT, ".pulsar", "layout.json")
    seed = f if os.path.exists(f) else os.path.join(J, "layout-seed.json")
    if not os.path.exists(seed) and os.environ.get("JOB_SEED"): say("no layout yet: the editor makes its own"); return
    d = json.load(open(seed, encoding="utf-8"))
    for win in d["windows"].values():
        b = win["window"]["bounds"]; b["origin"] = {"x": 0.0, "y": 0.0}; b["size"] = {"width": round(size[0], 1), "height": round(size[1], 1)}
    json.dump(d, open(f, "w", encoding="utf-8"), indent=2)
    say("screen work area", (r.right - r.left, r.bottom - r.top), "scale", scale, "window asked", [round(v) for v in size])

def phase_voxel(m):
    """The Earth planet of voxel_planet, one terrain version: the longest stops while a second copy of the level opens (a 30 s recording), then viewport flights: standing at eye height 8 s, 300 km in 20 s 12 km up, from 300 km down to eye height in 20 s; last a recording standing there. The full recordings of the terrain's own stages come from voxel_flight."""
    import math; R = 6371000.0; Hh = 6371169.0; D = os.path.join(J, "voxel", TAG); f = PROJECT + "/scene/second.level"; os.makedirs(D, exist_ok=True); w = {"viewport": f}
    drawing(m); r = settle(m, 30, 120); say("first level settled", r["seconds"], r["stable"]); m.call("profile_start", target="editor", duration_seconds=30, wait=False); time.sleep(2)
    m.call("level_editor_set_keep_rendering", keep=False); t = time.time(); m.call("editor_open_file", path=f.replace("/", "\\"))
    while time.time() - t < 120:
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(.2)
    m.call("level_editor_set_keep_rendering", keep=True, file_path=f); say("OPEN", TAG, "level answers after", round(time.time() - t, 2), "s"); time.sleep(32)
    for _ in range(60):
        q = m.call("profile_status")
        if not (q.get("recording") or q.get("running")): break
        time.sleep(1)
    for n in ("helio_frame", "wgpui: renderer draw"):
        try: say("GAPS", TAG, n, json.dumps(m.call("profile_query_sql", recording="latest", timeout=300, limit=8, sql=f"SELECT start_ns, duration_ns, gap FROM (SELECT start_ns, duration_ns, start_ns - LAG(start_ns) OVER (ORDER BY start_ns) AS gap FROM profile_events WHERE name = '{n}') ORDER BY gap DESC LIMIT 8"))[:1500])
        except Exception as e: say("GAPS", n, "failed:", str(e)[:300])
    try: say("LONG", TAG, json.dumps(m.call("profile_query_sql", recording="latest", timeout=300, limit=25, sql="SELECT name, thread_name, duration_ns FROM profile_events WHERE thread_id <> 0 AND depth <= 3 ORDER BY duration_ns DESC LIMIT 25"))[:4000])
    except Exception as e: say("LONG failed:", str(e)[:300])
    drawing(m, f); home = dict(x=0.0, y=Hh, z=0.0, yaw=0.0, pitch=-0.08); m.call("level_editor_set_camera", **home, file_path=f); r = settle(m, 40, 120); say("settled", r["seconds"], r["stable"], summary([perf(m, 1000)])); covered()
    def at(t, a, h, pitch): return dict(seconds=float(t), x=math.sin(a) * (R + h), y=math.cos(a) * (R + h), z=0.0, yaw=0.0, pitch=float(pitch))
    A = 300000 / R; n = 80; low = Hh - R
    cross = [at(20 * i / n, A * (1 - i / n), 12000, -.35) for i in range(n + 1)]; land = [at(20 * i / n, 0, 300000 * (low / 300000) ** (i / n), -.9 + .82 * i / n) for i in range(n + 1)]
    for name, keys, caps in (("still", [dict(seconds=0.0, **home), dict(seconds=8.0, **home)], (4.0,)), ("cross", cross, (6.0, 14.0)), ("land", land, (8.0, 14.0, 19.5))):
        for leg, c in (("timed", ()), ("pictures", caps)):
            d = os.path.join(D, name if leg == "timed" else name + "-pictures"); m.call("viewport_flight", timeout=900, folder=d, keys=keys, captures=list(c), settle_limit_seconds=20, timeout_seconds=800, **w)
            if leg == "pictures": continue
            x = json.load(open(os.path.join(d, "flight.json"), encoding="utf-8")); F = x["frames"]; I = sorted(z["interval_ms"] for z in F); C = [z["cpu_ms"] for z in F if z["cpu_ms"]]; G = [z["gpu_ms"] for z in F if z["gpu_ms"]]
            say("FLIGHT", TAG, name, x["resolution"], "settled", x["start"]["settled"], "frames", len(F), "interval mean", round(st.mean(I), 2), "p50", round(st.median(I), 2), "p99", round(I[int(len(I) * .99)], 2), "longest", round(I[-1], 2), "cpu mean", round(st.mean(C), 2), "longest", round(max(C), 2), "gpu mean", round(st.mean(G), 2))
    m.call("level_editor_set_camera", **home, file_path=f); time.sleep(3); cpu_record(m, "voxel-" + TAG + "-still")

def phase_quit(m):
    """Closes the editor by WM_CLOSE while plain Sponza draws and the camera moves 60 times a second; main() then prints the exit code. JOB_QUIT_LEVEL: another level."""
    import math; f = PROJECT + "/" + (os.environ.get("JOB_QUIT_LEVEL") or "scene/intel_sponza.level"); stop = threading.Event(); n = [0]
    m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\"))
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    drawing(m, f); t = time.time(); g = 0  # the first compile of a build can take a minute; until then the status screen is drawn, at 60 fps with no GPU time
    wait = float(os.environ.get("JOB_WAIT", "300")); dumps = [40, 200]
    while time.time() - t < wait:
        g = summary([perf(m, 500)])["gpu_ms"]
        if g > 1: break
        if dumps and time.time() - t > dumps[0]:
            n = dumps.pop(0); r = subprocess.run([sys.executable, "-I", "D:/pulsar-builds/jobs/quit/stacks.py", str(PID), f"D:/pulsar-builds/results/hang/{TAG}-stacks-{n}s.txt", "D:/pulsar-builds/kept/editor-fps-" + os.environ.get("JOB_KEPT", "")], capture_output=True, text=True, timeout=240); say("STACKS", n, (r.stdout + r.stderr)[-600:])
        time.sleep(1)
    say("DREW", TAG, "the level" if g > 1 else "NOT the level", "after", round(time.time() - t, 1), "s more,", round(time.time() - T0, 1), "s after the start"); time.sleep(10)
    def go():
        c = Mcp(m.url, m.token); t = time.time()
        while not stop.is_set():
            try: c.call("level_editor_set_camera", timeout=5, x=2.4 + math.sin(time.time() - t), y=1.7, z=-.4, yaw=1.571 + .3 * math.sin(time.time() - t), pitch=0.0, file_path=f); n[0] += 1
            except Exception:
                if not running(PID): return
            time.sleep(.012)
    th = threading.Thread(target=go); th.start(); time.sleep(4); say("before closing: camera steps", n[0], summary([perf(m, 500)])); a = n[0]
    big = max(windows_of(PID), key=lambda v: v[2] * v[3]); t = time.perf_counter(); close_window(big[0])
    while running(PID) and time.perf_counter() - t < 60: time.sleep(.005)
    d = time.perf_counter() - t; gone = not running(PID); stop.set(); th.join(); say("QUIT", TAG, "gone" if gone else "NOT gone", "after", round(d, 3), "s; camera steps after the close", n[0] - a)

def phase_lit(m):
    """Lit Sponza standing still in the nave (jobs/lights93/glass3.sh): every GPU pass, the middle of 60 readings of half a second, as JSON for litreport.py; one picture."""
    f = PROJECT + "/scene/intel_sponza_bench.level"; m.call("level_editor_set_keep_rendering", keep=False); time.sleep(2); m.call("editor_open_file", path=f.replace("/", "\\"))
    for i in range(180):
        try: m.call("level_editor_get_camera", file_path=f); break
        except Exception: time.sleep(1)
    drawing(m, f); m.call("level_editor_set_camera", x=2.398584886188192, y=1.7, z=-0.4, yaw=1.571, pitch=0.0128, file_path=f); t = time.time()
    while time.time() - t < 300 and summary([perf(m, 500)])["gpu_ms"] <= 1: time.sleep(1)
    r = settle(m, 45, 120); say("settled", r["seconds"], r["stable"]); P = [perf(m, 500) for _ in range(60)]; v = viewport(P[-1]); q = live_passes(P, v["label"]); s = summary(P)
    json.dump({"tag": TAG, "summary": s, **q}, open(os.path.join(os.environ["JOB_OUT"], TAG + ".json"), "w"), indent=1)
    say("LIT", TAG, s, {k: q["passes"].get(k) for k in ("DeferredLight", "Transparent", "TransparentPass")}, "views", q["views"], "maybe old", q["maybe_old"])
    m.call("viewport_screenshot", path=os.path.join(os.environ["JOB_OUT"], TAG + ".png"), width=1920, height=1080, timeout_seconds=120, viewport=f)

def phase_seed(m):
    """The editor's own layout with the plain level open; written when it closes (smoke.sh keeps it as layout-seed.json)."""
    time.sleep(10)

def phase_weather(m):
    """The red desert's weather (jobs/weather/run.sh): still pictures at the start view, without the fog's weather, with three times its haze, from higher and higher, eight live frames in a row for flicker, then Play. Pictures go to JOB_OUT."""
    import math; O = os.environ["JOB_OUT"]; A = [158978.0, 3223286.8, -1036577.0]; R = math.sqrt(sum(x * x for x in A)); t0 = time.time(); Y = (0.0, 1.57, 3.14, 4.71)
    def at(yaw, pitch, up=0.0): m.call("level_editor_set_camera", **dict(zip("xyz", (x * (R + up) / R for x in A))), yaw=yaw, pitch=pitch)
    def pic(n, wait=4, **k):
        time.sleep(wait)
        try: m.call("viewport_screenshot", path=os.path.join(O, n + ".png"), timeout_seconds=180, **({"width": 1920, "height": 1080} if not k else k)); say("PIC", n, round(time.time() - t0, 1), "s after the level answered")
        except Exception as e: say("PIC", n, "FAILED", str(e)[:200])
    def fog(**v): say("SET", v, str(m.call("level_editor_set_component_properties", id="voxel_planet", class_name="GlobalFogComponent", properties=v))[:200])
    def four(tag):
        for y in Y: at(y, -.02); time.sleep(6); say("TIME", tag, y, summary([perf(m, 4000)])); pic(f"{tag}-yaw{y:.2f}", 0); pic(f"{tag}-yaw{y:.2f}-again", 0)
    time.sleep(max(0, 60 - (time.time() - t0))); say("CAMERA", m.call("level_editor_get_camera")); pic("6a-as-it-opens", 0); four("a")
    fog(follows_weather=False); time.sleep(5); four("b"); fog(follows_weather=True); time.sleep(5)
    at(0.0, -.02); pic("c-haze1-before", 6); fog(weather_haze=3.0); pic("c-haze3", 10); fog(weather_haze=1.0); pic("c-haze1-after", 10)
    q = dict(zip("xyz", A)); at(0.0, -.02); time.sleep(3)
    try: m.call("viewport_flight", folder=os.path.join(O, "live"), keys=[{"seconds": 0, **q, "yaw": 0.0, "pitch": -.02}, {"seconds": 6, **q, "yaw": 0.0, "pitch": -.02}], captures=[round(4 + i / 60 + .001, 4) for i in range(8)], step_seconds=1 / 60, animate=True, settle_limit_seconds=20, timeout_seconds=300, timeout=360); say("PIC live, eight frames in a row")
    except Exception as e: say("PIC live FAILED", str(e)[:300])
    for h, n, pitch in ((300, "300m", -.35), (3000, "3km", -.5), (12000, "12km", -.7), (40000, "40km", -.9), (6000000, "6000km", -1.5)): at(0.0, pitch, h); time.sleep(20); say("TIME", "d", n, summary([perf(m, 3000)])); pic("d-" + n, 0); pic("d-" + n + "-again", 0)
    H = dict(zip("xyz", (159142.2, 3226615.1, -1037647.3)))
    for y in Y: m.call("level_editor_set_camera", **H, yaw=y, pitch=-.2); time.sleep(20 if y == 0 else 8); say("TIME", "6a", y, summary([perf(m, 3000)])); pic(f"6a-3.5km-yaw{y:.2f}", 0); pic(f"6a-3.5km-yaw{y:.2f}-again", 0)
    try: m.call("viewport_flight", folder=os.path.join(O, "live-3.5km"), keys=[{"seconds": 0, **H, "yaw": 0.0, "pitch": -.2}, {"seconds": 8, **H, "yaw": 0.0, "pitch": -.2}], captures=[round(3 + i / 15 + .001, 4) for i in range(64)], step_seconds=1 / 60, animate=True, settle_limit_seconds=20, timeout_seconds=400, timeout=460); say("PIC live-3.5km, 64 frames over 4.3 s, camera still: does the weather jump once a second?")
    except Exception as e: say("PIC live-3.5km FAILED", str(e)[:300])
    at(0.0, -.02); time.sleep(10); t1 = time.time(); m.call("level_editor_play_control", action="play"); say("PLAY")
    for i in range(1, 6):
        time.sleep(max(0, 60 * i - (time.time() - t1))); pic(f"e-play-{i}min", 0, camera="play"); pic(f"e-play-{i}min-again", 0, camera="play")
    m.call("level_editor_play_control", action="stop"); time.sleep(5); say("play stopped")

def phase_mist(m):
    """One of the two valley projects of jobs/weather/run.sh (JOB_TAG: dawn, day): the level's own camera on the hill, the camera in the valley (also 5 and 15 m higher, in case the place lies in a tree), eight live frames in a row while the camera moves; at dawn also Play. Pictures go to JOB_OUT."""
    import math; O = os.environ["JOB_OUT"]; t0 = time.time(); V = (1190812.6, 6195281.4, -894681.6); c = m.call("level_editor_get_camera"); c = c.get("camera", c); say("CAMERA", c)
    def pic(n, **k):
        try: m.call("viewport_screenshot", path=os.path.join(O, n + ".png"), timeout_seconds=180, **(k or {"width": 1920, "height": 1080})); say("PIC", n, round(time.time() - t0, 1), "s after the level answered")
        except Exception as e: say("PIC", n, "FAILED", str(e)[:200])
    def times(n): p = perf(m, 4000); say("TIME", n, summary([p]), {x["pass"]: x["gpu_ms"] for x in p["passes"] if any(w in x["pass"].lower() for w in ("fog", "weather", "cloud", "atmos"))})
    def live(n, a, b):
        try: m.call("viewport_flight", folder=os.path.join(O, n), keys=[{"seconds": 0, **a}, {"seconds": 6, **b}], captures=[round(3 + i / 60 + .001, 4) for i in range(8)], step_seconds=1 / 60, animate=True, settle_limit_seconds=20, timeout_seconds=300, timeout=360); say("PIC", n, "eight frames in a row, camera moving")
        except Exception as e: say("PIC", n, "FAILED", str(e)[:300])
    A = ("x", "y", "z", "yaw", "pitch"); hill = {k: float(c[k]) for k in A}; R = math.sqrt(sum(x * x for x in V)); low = lambda up: dict(zip(A, (*(x * (R + up) / R for x in V), 1.761, -.160)))
    time.sleep(60); times(TAG + " hill"); pic(TAG + "-1-hill"); pic(TAG + "-1-hill-again"); live(TAG + "-live-hill", hill, {**hill, "yaw": hill["yaw"] + .15})
    for up in (0, 5, 15): m.call("level_editor_set_camera", **low(up)); time.sleep(20 if up == 0 else 8); times(f"{TAG} valley +{up} m"); pic(f"{TAG}-2-valley-up{up}")
    a = low(5); s = 8.0; b = dict(a, x=a["x"] + s * math.sin(a["yaw"])); live(TAG + "-live-valley", a, {**b, "yaw": a["yaw"] + .15})
    if TAG == "dawn":
        m.call("level_editor_set_camera", **hill); time.sleep(8); m.call("level_editor_play_control", action="play"); say("PLAY"); time.sleep(10); pic("dawn-5-play", camera="play"); time.sleep(5); pic("dawn-5-play-again", camera="play"); m.call("level_editor_play_control", action="stop"); time.sleep(5)

def phase_mist2(m):
    """The second look at the valleys (incoming/morning-mist-2/job.md; JOB_TAG: dawn, day): the hill and the valley; at dawn also Play: the same view just before Play and 1, 3 and 10 s after it (do the clouds jump?), the player's eyes, and eight frames in a row with the camera moving slowly while the game runs."""
    import math; O = os.environ["JOB_OUT"]; t0 = time.time(); V = (1190812.6, 6195281.4, -894681.6); c = m.call("level_editor_get_camera"); c = c.get("camera", c); say("CAMERA", c); A = ("x", "y", "z", "yaw", "pitch"); hill = {k: float(c[k]) for k in A}; R = math.sqrt(sum(x * x for x in V))
    def pic(n, **k):
        try: m.call("viewport_screenshot", path=os.path.join(O, n + ".png"), timeout_seconds=180, **(k or {"width": 1920, "height": 1080})); say("PIC", n, round(time.time() - t0, 1), "s after the level answered")
        except Exception as e: say("PIC", n, "FAILED", str(e)[:200])
    def times(n): p = perf(m, 4000); say("TIME", n, summary([p]), {x["pass"]: x["gpu_ms"] for x in p["passes"] if any(w in x["pass"].lower() for w in ("fog", "weather", "cloud", "atmos"))})
    def live(n, a, b):
        try: m.call("viewport_flight", folder=os.path.join(O, n), keys=[{"seconds": 0, **a}, {"seconds": 6, **b}], captures=[round(3 + i / 60 + .001, 4) for i in range(8)], step_seconds=1 / 60, animate=True, settle_limit_seconds=20, timeout_seconds=300, timeout=360); say("PIC", n, "eight frames in a row, camera moving")
        except Exception as e: say("PIC", n, "FAILED", str(e)[:300])
    time.sleep(70); times(TAG + " hill"); pic(TAG + "-1-hill")
    if TAG == "dawn":
        for up in (0, 5): m.call("level_editor_set_camera", **dict(zip(A, (*(x * (R + up) / R for x in V), 1.761, -.160)))); time.sleep(20 if up == 0 else 8); times(f"{TAG} valley +{up} m"); pic(f"{TAG}-2-valley-up{up}")
        m.call("level_editor_set_camera", **hill); time.sleep(12); pic("dawn-before-play"); t1 = time.time(); m.call("level_editor_play_control", action="play"); say("PLAY")
        for w in (1, 3, 10): time.sleep(max(0, w - (time.time() - t1))); pic(f"dawn-play-{w}s-editor-camera")
        pic("dawn-5-play", camera="play"); live("dawn-play-live-hill", hill, {**hill, "x": hill["x"] + 12, "yaw": hill["yaw"] + .15}); pic("dawn-5-play-later", camera="play"); m.call("level_editor_play_control", action="stop"); time.sleep(5); say("play stopped")

def _shots(m, words):
    """pic, times and to for the phases below: a picture into JOB_OUT, the times of the passes with one of the words in their names, the camera at a place looking along a direction."""
    import math; O = os.environ["JOB_OUT"]; t0 = time.time()
    def pic(n, **k):
        try: m.call("viewport_screenshot", path=os.path.join(O, n + ".png"), timeout_seconds=180, **(k or {"width": 1920, "height": 1080})); say("PIC", n, round(time.time() - t0, 1), "s after the level answered")
        except Exception as e: say("PIC", n, "FAILED", str(e)[:200])
    def times(n): p = perf(m, 4000); say("TIME", n, summary([p]), {x["pass"]: x["gpu_ms"] for x in p["passes"] if any(w in x["pass"].lower() for w in words)})
    def to(at, f):
        l = math.sqrt(sum(x * x for x in f)); f = [x / l for x in f]; m.call("level_editor_set_camera", **dict(zip("xyz", map(float, at))), yaw=math.atan2(f[0], -f[2]), pitch=math.asin(max(-1, min(1, f[1]))))
    return pic, times, to

def phase_desert2(m):
    """The red desert again with its new exposure (jobs/weather/main2.sh): as it opens, before Play and 1, 3, 10 and 60 s after it from the same place, the player's eyes, then without the fog's weather and with three times its haze; from 300 m and 3.5 km as the first time."""
    pic, times, _ = _shots(m, ("fog", "weather", "cloud", "atmos")); c = m.call("level_editor_get_camera"); c = c.get("camera", c); say("CAMERA", c); home = {k: float(c[k]) for k in ("x", "y", "z", "yaw", "pitch")}
    def fog(**v): say("SET", v, str(m.call("level_editor_set_component_properties", id="voxel_planet", class_name="GlobalFogComponent", properties=v))[:200])
    time.sleep(70); times("as it opens"); pic("desert2-1-as-it-opens"); pic("desert2-1-as-it-opens-again"); t1 = time.time(); m.call("level_editor_play_control", action="play"); say("PLAY")
    for w in (1, 3, 10, 60): time.sleep(max(0, w - (time.time() - t1))); pic(f"desert2-2-play-{w}s")
    pic("desert2-3-play-60s-player", camera="play"); times("play"); m.call("level_editor_play_control", action="stop"); time.sleep(20); pic("desert2-4-after-stop")
    fog(follows_weather=False); time.sleep(10); pic("desert2-5-follows-weather-off"); fog(follows_weather=True); time.sleep(10); fog(weather_haze=3.0); time.sleep(10); pic("desert2-6-haze-3"); fog(weather_haze=1.0); time.sleep(10); pic("desert2-7-haze-1-again")
    R = sum(home[k] ** 2 for k in "xyz") ** .5
    for up, n, pitch in ((300, "300m", -.35), (3500, "3.5km", -.2)):
        for y in (0.0, 1.57, 3.14, 4.71): m.call("level_editor_set_camera", **{k: home[k] * (R + up) / R for k in "xyz"}, yaw=y, pitch=pitch); time.sleep(20 if y == 0 else 8); pic(f"desert2-8-{n}-yaw{y:.2f}")

def phase_sea(m):
    """voxel_sea in three winds (jobs/weather/main2.sh): 5, 16 and 25 m/s, each from 3 m over the water to the horizon and from 300 m up, 10 s after the change and again 30 s later."""
    import math; pic, times, to = _shots(m, ("water", "sea", "ocean", "foam", "wave", "caustic", "fft")); time.sleep(60); times("4.5 as shipped"); pic("sea-0-as-it-opens")
    def place(h, down, z=70.0):
        a = math.asin(z / 1000); up = (0, math.cos(a), math.sin(a)); f = (0, -math.sin(a), math.cos(a)); d = math.radians(down); r = 1000.0 + h; to([x * r for x in up], [f[i] * math.cos(d) - up[i] * math.sin(d) for i in range(3)])
    for v in (5.0, 16.0, 25.0):
        say("SET", v, str(m.call("level_editor_set_component_properties", id="voxel_planet", class_name="WindComponent", properties={"speed": v}))[:200]); place(3, 5); time.sleep(10); pic(f"sea-{v:.0f}ms-3m"); time.sleep(20); times(f"{v:.0f} m/s from 3 m"); pic(f"sea-{v:.0f}ms-3m-later")
        place(300, 30); time.sleep(8); pic(f"sea-{v:.0f}ms-300m-30-down"); place(300, 55); time.sleep(4); times(f"{v:.0f} m/s from 300 m"); pic(f"sea-{v:.0f}ms-300m-55-down"); time.sleep(1); pic(f"sea-{v:.0f}ms-300m-55-down-again")

def phase_scout(m):
    """Looks for a place by hand: reads JOB_OUT/scout.jsonl, one camera a line ({"n": name, "at": [x, y, z], "f": [x, y, z]} or {"end": true}), and takes a picture of each as the lines are added; ends after JOB_SCOUT seconds."""
    pic, _, to = _shots(m, ()); O = os.environ["JOB_OUT"]; f = os.path.join(O, "scout.jsonl"); done = 0; end = time.time() + float(os.environ.get("JOB_SCOUT", "420")); time.sleep(20); say("CAMERA", m.call("level_editor_get_camera"))
    while time.time() < end:
        L = [l for l in open(f, encoding="utf-8").read().split("\n") if l.strip()] if os.path.exists(f) else []
        for l in L[done:]:
            done += 1; d = json.loads(l)
            if d.get("end"): return
            to(d["at"], d["f"]); time.sleep(d.get("wait", 12)); pic(d["n"]); say("SCOUT", d["n"])
        time.sleep(1)

def phase_storm(m):
    """The thunderstorm in a running game (jobs/storm-game/run.sh; JOB_TAG: over, far, tree): pictures and pass times at set minutes after Play, the game's own frame again and again as JPEG in between (flashes last under a second), the program's own sound. "over" first looks down on the place, so that a tree can be chosen; "tree" stands where storm-tree.json says, with a roof before it."""
    import math; O = os.environ["JOB_OUT"]; B = os.path.join(O, TAG + "-burst"); os.makedirs(B, exist_ok=True); stamps = open(os.path.join(O, TAG + "-burst.txt"), "a", encoding="utf-8")
    dot = lambda a, b: sum(x * y for x, y in zip(a, b)); mul = lambda a, k: [x * k for x in a]; add = lambda *v: [sum(x) for x in zip(*v)]; unit = lambda a: mul(a, 1 / math.sqrt(dot(a, a)))
    c = m.call("level_editor_get_camera"); c = c.get("camera", c); say("CAMERA", c); A = [float(c[k]) for k in "xyz"]; up = unit(A); north = unit(add([0, 0, -1.0], mul(up, up[2]))); east = [north[1] * up[2] - north[2] * up[1], north[2] * up[0] - north[0] * up[2], north[0] * up[1] - north[1] * up[0]]
    def to(at, f): f = unit(f); m.call("level_editor_set_camera", **dict(zip("xyz", at)), yaw=math.atan2(f[0], -f[2]), pitch=math.asin(max(-1, min(1, f[1]))))
    def pic(n, **k):
        try: m.call("viewport_screenshot", path=os.path.join(O, n + ".png"), timeout_seconds=120, **(k or {"width": 1920, "height": 1080})); say("PIC", n)
        except Exception as e: say("PIC", n, "FAILED", str(e)[:200])
    def times(n):
        P = [perf(m, 500) for _ in range(8)]
        if not any(viewport(p) for p in P): say("TIME", n, "no view draws", [(r["label"], r.get("fps")) for r in P[-1]["runtimes"]]); save(f"storm-{TAG}-{n.replace(' ', '-')}.json", P); return
        P = [p for p in P if viewport(p)]; v = viewport(P[-1]); q = live_passes(P, v["label"]) if v else {"passes": {}}; top = sorted(q["passes"].items(), key=lambda x: -x[1])
        say("TIME", n, summary(P), "top:", [t for t in top if not t[0].startswith("__")][:12]); save(f"storm-{TAG}-{n.replace(' ', '-')}.json", P)
    say("AXES up", up, "north", north, "east", east); time.sleep(60)
    if TAG == "tree":
        f = os.path.join(O, "storm-tree.json"); end = time.time() + 600
        while not os.path.exists(f) and time.time() < end: time.sleep(5)
        if not os.path.exists(f): say("no place under a tree was given"); return
        d = json.load(open(f)); to(d["eye"], d["forward"]); time.sleep(3)
        for r in d.get("spawn", []): say("SPAWN", str(m.call("level_editor_spawn_object", **r))[:300])
        time.sleep(15); say("CAMERA", m.call("level_editor_get_camera"))
    pic(TAG + "-before-play"); times("before play")
    if TAG == "over":
        down = add(mul(up, -math.cos(.08)), mul(north, math.sin(.08)))
        for n, e, k in (("centre", 0, 0), ("north", 0, 120), ("east", 120, 0), ("south", 0, -120), ("west", -120, 0)): to(add(A, mul(up, 100), mul(east, e), mul(north, k)), down); time.sleep(12); pic("over-down-" + n)
        for i in range(8): a = i * math.pi / 4; to(A, add(mul(north, math.cos(a)), mul(east, math.sin(a)))); time.sleep(3); pic(f"over-round-{i * 45:03d}")
        say("PLACES pictures are there"); m.call("level_editor_set_camera", **{k: float(c[k]) for k in ("x", "y", "z", "yaw", "pitch")}); time.sleep(8)
    play_camera(before=True); m.call("level_editor_play_control", action="play"); a = time.time(); last = None
    while time.time() - a < 300:
        p = m.call("level_editor_query_scene")["play"]
        if p.get("last_error"): say("PLAY FAILED", p["last_error"]); return
        if p["running"]: break
        time.sleep(.05)
    time.sleep(1); r = []
    while time.time() - a < 300:
        r = perf(m, 500)["runtimes"]
        if any(x.get("fps") for x in r): break
        time.sleep(.5)
    say("GAME DRAWS", round(time.time() - a, 1), "s after Play", [(x["label"], x.get("fps")) for x in r])
    t0 = time.time() + 10; say("PLAY (minutes count from 10 s later, when the sky has its weather) runs after", round(t0 - a, 2), "s; wall clock", round(t0, 2)); play_camera(); el = lambda: time.time() - t0; at = lambda s: time.sleep(max(0, s - el())); n = 0; bad = 0; rec = None
    def burst(until):
        nonlocal n, bad
        while el() < until and bad < 20:
            b = time.time(); f = f"{n:05d}.jpg"
            try: m.call("viewport_screenshot", camera="play", path=os.path.join(B, f), jpeg_quality=93, timeout_seconds=20); stamps.write(f"{f} {b - t0:.3f} {el():.3f}\n"); stamps.flush(); n += 1
            except Exception as e: bad += 1; say("burst", str(e)[:200]); time.sleep(.5)
    plan = {"over": [(5, "t"), (60, "p"), (150, "b"), (240, "p"), (243, "t"), (250, "b"), (480, "p"), (483, "t"), (492, "b"), (600, "")], "far": [(5, "t"), (60, "b"), (120, "p"), (123, "t"), (130, "b"), (240, "p"), (245, "b"), (360, "p"), (363, "t"), (372, "b"), (420, "")], "tree": [(60, "p"), (240, "p"), (560, "p"), (563, "b"), (585, "p"), (590, "")]}[TAG]
    for (s, what), nxt in zip(plan, plan[1:] + [(0, "")]):
        at(s)
        if rec is None and TAG != "tree" and s >= (150 if TAG == "over" else 60): w = plan[-1][0] + 5 - el(); say("SOUND recorder starts at", round(el(), 1)); rec = subprocess.Popen(["pwsh.exe", "-NoProfile", "-File", r"D:\pulsar-builds\tools\progsound.ps1", "-Id", str(PID), "-Seconds", str(int(w)), "-Out", os.path.join(O, TAG + ".wav")], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if what == "p": pic(f"{TAG}-minute-{s // 60}", camera="play"); pic(f"{TAG}-minute-{s // 60}-again", camera="play")
        elif what == "t": times(f"minute {s // 60}")
        elif what == "b": burst(nxt[0] - 1)
    if rec:
        try: say("SOUND", rec.communicate(timeout=60)[0].strip()[:600], "t0", round(t0, 3))
        except subprocess.TimeoutExpired: rec.kill(); say("SOUND recorder did not end")
    say("BURST", n, "frames"); m.call("level_editor_play_control", action="stop"); time.sleep(6); say("play stopped", m.call("level_editor_query_scene")["play"])

def main():
    size_window()
    if sys.argv[1:] == ["pair"]: gpu_use("before the editor starts")
    env = dict(os.environ); log = open(os.path.join(J, "editor.out"), "ab")
    p = subprocess.Popen([EXE, "--skip-compatibility-notice", "--project-path", PROJECT], stdout=log, stderr=log, env=env, cwd=J)
    global PID; PID = p.pid; say("editor pid", p.pid); rc = 1
    try:
        ep = None; end = time.time() + 180
        while time.time() < end and not ep:
            if p.poll() is not None: say("the editor ended by itself, exit code", p.returncode); return 2
            f = os.path.join(DATA, "mcp", f"endpoint-{p.pid}.json")
            if os.path.exists(f):
                try: ep = json.load(open(f, encoding="utf-8"))
                except Exception: pass
            time.sleep(0.5)
        if not ep: say("no MCP address within 180 s"); return 3
        say("MCP up", ep["url"], ep.get("project")); m = Mcp(ep["url"], ep["token"])
        for i in range(120):  # the level is open once the viewport answers
            try: perf(m, 100); m.call("level_editor_set_keep_rendering", keep=True); cam = m.call("level_editor_get_camera"); break
            except Exception as e:
                if i % 15 == 0: say("waiting for the level:", str(e)[:160])
                if p.poll() is not None: say("the editor ended, exit code", p.returncode); return 2
                time.sleep(1)
        else: say("the level never answered"); return 4
        say("level open", cam)
        try:  # the renderer's own words on API and ray queries, kept here: the editor deletes old log folders
            b = os.path.join(os.environ["APPDATA"], "Pulsar", "Pulsar_Engine", "data", "logs"); e = open(os.path.join(b, sorted(os.listdir(b))[-1], "engine.log"), encoding="utf-8", errors="replace").read()
            for x in dict.fromkeys(re.findall(r"Engine device: [^\r\n]{0,160}", e)): say("DEVICE", x)
        except Exception as x: say("DEVICE unknown", x)
        # trees of ee89b0f77: a see-through surface stops the viewport while this setting is off (fixed later, meshes bf99c37); in memory only, no file is written
        if (os.environ.get("JOB_KEPT") in ("main3", "mine3", "mine4", "base5", "wgpu5") or sys.argv[1:] == ["present"]) and not PROJECT.replace("\\", "/").rstrip("/").endswith("editor-fps/project"):
            say("SETTING", json.dumps(m.call("level_editor_set_session_setting", owner="transparency", key="bounced_light", value="true"))); time.sleep(3)
        for ph in sys.argv[1:]: say("== phase", ph); globals()["phase_" + ph](m)
        rc = 0
    except Exception: traceback.print_exc()
    finally:
        if p.poll() is None:
            v = windows_of(p.pid)  # as its close button does; taskkill closed it only while it lay on top of the 16x16 helper window
            if v: say("asked to close", v); close_window(max(v, key=lambda x: x[2] * x[3])[0])
            else: subprocess.run(["taskkill", "/PID", str(p.pid)], capture_output=True)
            try: p.wait(15)
            except subprocess.TimeoutExpired: subprocess.run(["taskkill", "/F", "/PID", str(p.pid)], capture_output=True); p.wait(15)
        say("editor closed, exit", p.returncode); caches("editor closed")
        logs = sorted(glob.glob(os.path.join(DATA, "logs", "*")), key=os.path.getmtime)
        if logs: say("log folder", logs[-1])
    return rc
if sys.argv[1:] == ["--size-only"]: size_window()
else: sys.exit(main())
