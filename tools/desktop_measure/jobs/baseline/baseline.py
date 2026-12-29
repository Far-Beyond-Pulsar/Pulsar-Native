"""baseline.py <exe> <out dir> <dx12|vulkan> <level>[,<level>...]   one editor start per level: still time per pass, frame, memory, a picture.
Start it inside timing.sh + gpu.sh from a slot. Reads and measures; it saves no level. Standard library only."""
import ctypes, json, os, re, statistics as st, subprocess, sys, threading, time, traceback, urllib.request
EXE, OUT, API, LEVELS = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4].split(",")
PROJECT = "D:/pulsar-builds/projects/voxel-reference-project"; DATA = os.path.join(os.environ["APPDATA"], "Pulsar", "Pulsar_Engine", "data")
assert os.environ["APPDATA"].lower().startswith("d:\\pulsar-builds\\home-"), "not the private home"
# x, y, z, yaw, pitch. None: where the level's own camera stands
POSES = {"intel_sponza": {"nave11": (2.3986, 1.7, -0.4, 1.571, 0.0128), "open": (-8.0, 7.0, -0.4, 1.571, 0.0)}, "intel_sponza_curtains": {"nave05": (-2.7, 1.7, -2.45, 0.0, 0.0)},
         "intel_sponza_ivy": {"open": (-8.0, 1.7, -0.4, 1.571, 0.2)}, "intel_sponza_knight": {"open": (-8.0, 1.7, -0.4, 1.571, 0.0)}}
os.makedirs(OUT, exist_ok=True); T0 = time.time()
def say(*a): print(f"[{time.time()-T0:6.1f}]", *a, flush=True)
class Mcp:
    def __init__(s, url, token): s.url, s.token, s.n = url, token, 0
    def call(s, name, timeout=180, **args):
        s.n += 1; b = json.dumps({"jsonrpc": "2.0", "id": s.n, "method": "tools/call", "params": {"name": name, "arguments": args}}).encode()
        r = urllib.request.Request(s.url, b, {"Authorization": "Bearer " + s.token, "Content-Type": "application/json", "Accept": "application/json"})
        with urllib.request.urlopen(r, timeout=timeout) as f: d = json.loads(f.read())
        if "error" in d: raise RuntimeError(f"{name}: {d['error']}")
        r = d["result"]; t = "\n".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        if r.get("isError"): raise RuntimeError(f"{name}: {t[:800]}")
        if r.get("structuredContent") is not None: return r["structuredContent"]
        try: return json.loads(t)
        except Exception: return {"text": t}
def view(p):
    rows = [r for r in p["runtimes"] if r.get("fps")]; return max(rows, key=lambda r: (r["output_width"] or 0) * (r["output_height"] or 0)) if rows else None
def settle(m, least=15, most=120):
    t, seen = time.time(), []
    while True:
        r = view(m.call("show_performance", window_ms=1000)); seen.append(r and (r["fps"], r["gpu_ms"] or 0)); w = seen[-6:]
        ok = len(w) == 6 and all(w) and all(max(abs(v[i] - st.median(x[i] for x in w)) for v in w) <= 0.06 * max(st.median(x[i] for x in w), 0.1) for i in (0, 1))
        if (time.time() - t >= least and ok) or time.time() - t >= most: return round(time.time() - t), ok
        time.sleep(0.2)
def gpu_memory(pid):
    q = "(Get-Counter '\\GPU Process Memory(pid_%d*)\\Dedicated Usage','\\GPU Process Memory(pid_%d*)\\Shared Usage' -ErrorAction Ignore).CounterSamples | ForEach-Object { $_.Path + '=' + $_.CookedValue }" % (pid, pid)
    o = subprocess.run(["powershell.exe", "-NoProfile", "-c", q], capture_output=True, text=True).stdout; d = sum(float(l.split("=")[-1].replace(",", ".")) for l in o.splitlines() if "dedicated" in l.lower()); s = sum(float(l.split("=")[-1].replace(",", ".")) for l in o.splitlines() if "shared" in l.lower())
    ram = subprocess.run(["powershell.exe", "-NoProfile", "-c", f"(Get-Process -Id {pid}).PrivateMemorySize64"], capture_output=True, text=True).stdout.strip()
    return {"vram_mb": round(d / 1048576), "shared_mb": round(s / 1048576), "ram_mb": round(int(ram or 0) / 1048576)}
def still(m, pid, tag):
    long = [m.call("show_performance", window_ms=5000) for _ in range(4)]; short = [m.call("show_performance", window_ms=100) for _ in range(30)]
    lab = view(long[-1])["label"]; seen = {}
    for p in long + short:
        for r in p["passes"]:
            if r["runtime"] == lab: seen.setdefault(r["pass"], []).append(r["gpu_ms"])
    v = [view(p) for p in long]; s = {k: round(st.median(x[k] or 0 for x in v), 3) for k in ("fps", "frame_ms", "cpu_ms", "gpu_ms")}
    l = v[-1]; s |= {"res": f'{l["internal_width"]}x{l["internal_height"]}->{l["output_width"]}x{l["output_height"]}', "upscaling": l["upscaling"], "memory": gpu_memory(pid)}
    s["passes"] = dict(sorted(((k, round(st.median(x), 3)) for k, x in seen.items()), key=lambda x: -x[1])); s["passes_sum"] = round(sum(s["passes"].values()), 3)
    json.dump(s, open(os.path.join(OUT, tag + ".json"), "w"), indent=1); say(tag, {k: x for k, x in s.items() if k != "passes"}); say("  ", ", ".join(f"{k} {x}" for k, x in list(s["passes"].items())[:14])); return s
def run(level):
    cfg = os.path.join(os.environ["APPDATA"], "PulsarEngine", "editor"); r = os.path.join(cfg, "renderer.toml"); keep = open(r, encoding="utf-8").read()
    open(r, "w", encoding="utf-8").write(re.sub(r'(?m)^backend_preference = .*', f'backend_preference = "{API}"', keep))
    vp = os.path.join(cfg, "viewport.toml"); vt = open(vp, encoding="utf-8").read() if os.path.exists(vp) else ""
    if "reduce_unfocused" not in vt: open(vp, "a", encoding="utf-8").write("\nreduce_unfocused = false\n")
    lay = os.path.join(PROJECT, ".pulsar", "layout.json"); 
    if os.path.exists(lay): os.remove(lay)
    env = dict(os.environ, PULSAR_BACKGROUND_WINDOWS="1", PULSAR_MCP="1", PULSAR_MCP_PORT="47991", PULSAR_VIEWPORT_AMBIENT_FPS="0", HELIO_SHADER_HOT_RELOAD="0", WGPU_BACKEND=API)
    tag0 = f"{level}-{API}"; log = open(os.path.join(OUT, tag0 + ".editor.log"), "w"); rc = "failed"
    p = subprocess.Popen([EXE, "--skip-compatibility-notice", "--project-path", PROJECT], stdout=log, stderr=log, env=env, cwd=os.environ.get("BASE_CWD") or None); say("editor", p.pid, tag0)
    try:
        ep, f, end = None, os.path.join(DATA, "mcp", f"endpoint-{p.pid}.json"), time.time() + 180
        while time.time() < end and not ep:
            if p.poll() is not None: say("ENDED BY ITSELF", hex(p.returncode & 0xffffffff)); return
            try: ep = json.load(open(f, encoding="utf-8"))
            except Exception: time.sleep(0.5)
        if not ep: say("NO MCP ADDRESS"); return
        m = Mcp(ep["url"], ep["token"]); path = f"{PROJECT}/scene/{level}.level".replace("/", "\\")
        for i in range(150):
            try: m.call("editor_open_file", path=path); m.call("level_editor_set_keep_rendering", keep=True, file_path=path); break
            except Exception as e:
                if i % 20 == 0: say("waiting:", str(e)[:200])
                if p.poll() is not None: say("ENDED BY ITSELF", hex(p.returncode & 0xffffffff)); return
                time.sleep(1)
        lg = os.path.join(DATA, "logs"); e = open(os.path.join(lg, sorted(os.listdir(lg))[-1], "engine.log"), encoding="utf-8", errors="replace").read()
        for x in dict.fromkeys(re.findall(r"Engine device: [^\r\n]{0,200}", e)): say("DEVICE", x)
        for name, c in POSES.get(level, {"own": None}).items():
            if c: m.call("level_editor_set_camera", file_path=path, **dict(zip(("x", "y", "z", "yaw", "pitch"), map(float, c))))
            say("settled", settle(m)); still(m, p.pid, f"{level}-{name}-{API}")
            try: m.call("viewport_screenshot", path=os.path.join(OUT, f"{level}-{name}-{API}.png"), width=1920, height=1080, timeout_seconds=120, file_path=path)
            except Exception as x: say("no picture:", str(x)[:300])
        e = open(os.path.join(lg, sorted(os.listdir(lg))[-1], "engine.log"), encoding="utf-8", errors="replace").read()
        say("lost devices:", len(re.findall(r"(?i)device (?:was )?lost|DXGI_ERROR|VK_ERROR_DEVICE_LOST", e)), "errors:", len(re.findall(r"(?m)^.*\bERROR\b", e))); rc = "ok"
    except Exception: traceback.print_exc()
    finally:
        if p.poll() is None:
            subprocess.run(["taskkill", "/PID", str(p.pid)], capture_output=True)
            try: p.wait(15)
            except subprocess.TimeoutExpired: subprocess.run(["taskkill", "/F", "/PID", str(p.pid)], capture_output=True); p.wait(15)
        open(r, "w", encoding="utf-8").write(keep); say("closed", tag0, rc)
for l in LEVELS: run(l)
