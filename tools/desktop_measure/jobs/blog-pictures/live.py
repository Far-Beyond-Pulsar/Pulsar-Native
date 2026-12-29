"""live.py hold <minutes>: inside build.sh > gpu.sh, from slots/1. Runs what `just live` runs on live-project and waits.
live.py view: my own window with the source file as it is on the disk, the tool's output and a clock since the last save.
live.py edit <old> <new>: saves the change, waits for the tool's answer, says the seconds.
live.py film <name> <old> <new> <after s>: the same while both windows are recorded."""
import ctypes, glob, json, os, re, subprocess, sys, time
sys.path.insert(0, "D:/pulsar-builds/jobs/blog-pictures"); import ed
J, SLOT = ed.J, "D:/pulsar-builds/slots/1"; LOG = J + "/logs/live.log"; STATE = J + "/live-save.txt"; END = J + "/live-end"
SRC = SLOT + "/crates/editor/ui_level_editor/src/ui/viewport/components/warnings_overlay.rs"
BUILD = "--release -p pulsar_engine -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features pulsar_engine/link-plugins,scenedb_impl/gpu"
ANSI = re.compile(r"\x1b\[[0-9;]*m")
def log(): return ANSI.sub("", open(LOG, encoding="utf-8", errors="replace").read()) if os.path.exists(LOG) else ""
def hold(minutes):
    assert "home-1" in os.environ["APPDATA"]
    for f in (END, STATE): os.path.exists(f) and os.remove(f)
    env = dict(os.environ, PULSAR_BACKGROUND_WINDOWS="1", PULSAR_MCP_PORT="47981", NO_COLOR="1")
    out = open(LOG, "wb"); p = subprocess.Popen(["cargo", "run", "--locked", "--manifest-path", "tools/live_edit/Cargo.toml", "--", "--build", BUILD, "--",
        "--skip-compatibility-notice", "--project-path", J + "/live-project"], cwd=SLOT, stdout=out, stderr=out, stdin=subprocess.DEVNULL, env=env)
    end = time.time() + 60 * float(minutes); start = time.time(); seen = None
    while time.time() < end and not os.path.exists(END) and p.poll() is None:
        if not seen:
            for f in glob.glob(ed.DATA + "/mcp/endpoint-*.json"):
                if os.path.getmtime(f) > start: seen = int(re.findall(r"endpoint-(\d+)", f)[0]); json.dump({"pid": seen, **json.load(open(f))}, open(ed.HELD, "w")); print("editor", seen, round(time.time() - start), "s", flush=True)
        time.sleep(.5)
    print("ending", p.poll(), flush=True)
    if seen: subprocess.run(["taskkill", "/PID", str(seen)], capture_output=True)
    try: p.wait(25)
    except subprocess.TimeoutExpired: subprocess.run(["taskkill", "/F", "/T", "/PID", str(p.pid)], capture_output=True)
    if os.path.exists(ed.HELD): os.remove(ed.HELD)
def view():
    import tkinter as tk
    u = ctypes.windll.user32; W, H = 860, 1080
    r = tk.Tk(); r.withdraw(); r.overrideredirect(True); r.geometry(f"{W}x{H}+60+60"); r.title("live-view"); r.configure(bg="#11151b"); r.tk.call("tk", "scaling", 1.0)
    M = ("Consolas", -23)
    def lab(text, y, fg="#8b98a8", font=("Segoe UI", -24)): l = tk.Label(r, text=text, bg="#11151b", fg=fg, font=font, anchor="w", justify="left"); l.place(x=32, y=y); return l
    lab("warnings_overlay.rs  (crate ui_level_editor)", 26); code = tk.Text(r, bg="#0b0e13", fg="#c7d0db", font=M, bd=0, highlightthickness=0, padx=20, pady=16, wrap="none"); code.place(x=28, y=70, width=W - 56, height=392)
    code.tag_config("hot", foreground="#ffd479", background="#2c2a1c")
    lab("just live", 500); out = tk.Text(r, bg="#0b0e13", fg="#c7d0db", font=("Consolas", -22), bd=0, highlightthickness=0, padx=20, pady=16, wrap="word"); out.place(x=28, y=544, width=W - 56, height=250)
    lab("Since the save", 836); clock = lab("", 872, "#ffffff", ("Segoe UI Semibold", -92))
    def tick():
        s = open(SRC, encoding="utf-8").read().splitlines(); i = next((k for k, l in enumerate(s) if ".font_weight(FontWeight::SEMIBOLD)" in l and ".child(" in "".join(s[k:k + 3])), 0)
        part = s[i - 4:i + 7]; cut = min(len(l) - len(l.lstrip()) for l in part if l.strip()); text = "\n".join(f"{i - 3 + k}  {l[cut:]}" for k, l in enumerate(part))
        if text != getattr(code, "was", None):
            code.was = text; code.delete("1.0", "end"); code.insert("1.0", text); code.tag_add("hot", "7.0", "7.end")
        lines = [re.sub(r"^\S+Z\s+", "", l) for l in log().splitlines() if re.search(r"Ready|ui_level_editor|starts again", l) and "Compiling" not in l and "warning:" not in l][-3:]
        t = "\n".join(l[:170] for l in lines)
        if t != getattr(out, "was", None): out.was = t; out.delete("1.0", "end"); out.insert("1.0", t)
        if os.path.exists(STATE):
            a = open(STATE).read().split(); clock.config(text=f"{(float(a[1]) if len(a) > 1 else time.time()) - float(a[0]):.1f} s")
        else: clock.config(text="–")
        r.after(33, tick)
    r.update_idletasks(); tick(); r.update(); h = u.GetParent(r.winfo_id()) or r.winfo_id(); r.deiconify(); u.SetWindowPos(h, 1, 60, 60, W, H, 0x10 | 0x40)   # at the back, no focus
    open(J + "/view-pid", "w").write(str(os.getpid())); r.mainloop()
def save(old, new):
    s = open(SRC, encoding="utf-8", newline="").read(); assert s.count(old) == 1, (s.count(old), old)
    n = len(log()); open(SRC, "w", encoding="utf-8", newline="").write(s.replace(old, new)); t = time.time(); open(STATE, "w").write(str(t)); return n, t
def answer(n): return [l for l in log()[n:].splitlines() if "ui_level_editor" in l and re.search(r"live|needs a new start|nothing|no such|rror", l)]
def edit(old, new):
    n, t = save(old, new)
    while not answer(n) and time.time() - t < 420: time.sleep(.05)
    d = time.time(); open(STATE, "w").write(f"{t} {d}"); print(round(d - t, 1), "s", answer(n), flush=True)
def film(name, old, new, after):
    import threading, queue
    ew, vw = ed.main_window(json.load(open(ed.HELD))["pid"]), ed.main_window(int(open(J + "/view-pid").read())); print("windows", ew[2:], vw[2:]); recs = []
    for tag, w in (("editor", ew), ("view", vw)):
        g = ed.Grab(w[0], w[2], w[3]); f = subprocess.Popen([ed.FF, "-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "bgra", "-s", f"{w[2]}x{w[3]}", "-r", "30", "-i", "-", "-c:v", "libx264", "-preset", "ultrafast", "-qp", "6", f"{J}/out/save/{name}-{tag}.mkv"], stdin=subprocess.PIPE)
        q = queue.Queue(30); th = threading.Thread(target=lambda f=f, q=q: [f.stdin.write(d) for d in iter(q.get, None)]); th.start(); recs.append((g, f, q, th))
    t0 = time.perf_counter(); k = late = 0; n = t = d = None; worst = 0
    while True:
        due = t0 + k / 30; now = time.perf_counter()
        if now < due: time.sleep(due - now)
        elif now - due > 1 / 30: late += 1; worst = max(worst, now - due)
        for g, f, q, th in recs: g.frame(); q.put(g.view.raw)
        k += 1; e = time.perf_counter() - t0
        if t is None and e >= 4: n, t = save(old, new); print("saved at", round(e, 2), flush=True)
        if t and not d and answer(n): d = time.time(); open(STATE, "w").write(f"{t} {d}"); done = e; print("answer at", round(e, 2), round(d - t, 1), "s", answer(n), flush=True)
        if (d and e > done + float(after)) or e > 400: break
    for g, f, q, th in recs: q.put(None); th.join(); f.stdin.close(); f.wait()
    print(k, "frames", late, "late, worst", round(worst, 3))
def shot(name): h, t, W, H = ed.main_window(json.load(open(ed.HELD))["pid"]); g = ed.Grab(h, W, H); g.frame(); ed.png(f"{J}/shots/{name}.png", W, H, g.view.raw)
def auto():
    """waits for the session, then: size, picture, the edit without recording, the recorded one, picture. The session stays open."""
    t = time.time()
    while not ("Ready: save" in log() and os.path.exists(ed.HELD)):
        if time.time() - t > 9000: return
        time.sleep(1)
    print("ready", time.strftime("%T"), flush=True); print(ed.resize(json.load(open(ed.HELD))["pid"], 1500, 1080)[2:]); time.sleep(3); shot("live-0")
    edit('.child("Renderer diagnostics")', '.child("Render notes")'); time.sleep(2); shot("live-1"); os.remove(STATE); time.sleep(1)
    film("take1", '.child("Render notes")', '.child("Edited while running")', 6); shot("live-2"); print("done", time.strftime("%T"), flush=True)
if __name__ == "__main__":
    a = sys.argv[1:]; {"hold": hold, "view": view, "edit": edit, "film": film, "auto": auto, "end": lambda: open(END, "w").close()}[a[0]](*a[1:])
