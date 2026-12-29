"""take.py look <level> <tag> [t ...]: opens the level, a still in edit mode, plays, stills of the game at those seconds of play, the window once, stops, prints problems.
   take.py film <level> <mp4> <seconds> [x y w h]: plays and records the window (or that part of it) from the moment play runs."""
import json, sys, time
sys.path.insert(0, "D:/pulsar-builds/jobs/blog-pictures"); import ed
from ed import say
SH = ed.J + "/shots"; import os; os.makedirs(SH, exist_ok=True)
held = json.load(open(ed.HELD)); m = ed.Mcp(held["url"], held["token"]); pid = held["pid"]
def tryit(what, f):
    try: return f()
    except Exception as e: say(what, "FAILED", str(e)[:600])
def play():
    m.call("level_editor_play_control", action="play", file_path=level); t = time.time()
    while time.time() - t < 90:
        p = m.call("level_editor_query_scene", file_path=level).get("play", {})
        if p.get("last_error"): say("PLAY FAILED", p["last_error"]); return None
        if p.get("running"): say("running after", round(time.time() - t, 1)); return time.time()
        time.sleep(.1)
    say("play never ran"); return None
def stop(): tryit("stop", lambda: m.call("level_editor_play_control", action="stop", file_path=level))
a = sys.argv[1:]; level = a[1]
o = m.call("editor_open_file", path=level); say(o); level = o["opened"]; time.sleep(6 if a[0] == "look" else 3)
say("window", ed.resize(pid, 2400, 1332)[2:]); time.sleep(1); tryit("keep", lambda: m.call("level_editor_set_keep_rendering", keep=True, file_path=level))
if a[0] == "look":
    tag = a[2]; tryit("edit", lambda: m.call("viewport_screenshot", path=f"{SH}/{tag}-edit.png", width=1920, height=1080, viewport=level, timeout_seconds=60))
    on = play()
    if on:
        for s in map(float, a[3:]):
            time.sleep(max(0, on + s - time.time())); tryit("shot", lambda: m.call("viewport_screenshot", camera="play", viewport=level, path=f"{SH}/{tag}-{s:04.1f}.png", timeout_seconds=20))
        h, t, W, H = ed.main_window(pid); g = ed.Grab(h, W, H); g.frame(); ed.png(f"{SH}/{tag}-window.png", W, H, g.view.raw); say("window", W, H, t)
    stop()
elif a[0] == "film":
    if play(): ed.record(pid, a[2], float(a[3]), tuple(map(int, a[4:8])) if len(a) > 7 else None)
    stop()
r = tryit("problems", lambda: m.call("problems_list")); say(json.dumps(r)[:2500])
