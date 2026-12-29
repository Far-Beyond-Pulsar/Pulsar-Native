"""ponds.py <before|at>: the still level from the brief's camera, through the editor's own screenshot tool."""
import json, sys, time, os
sys.path.insert(0, "D:/pulsar-builds/jobs/blog-pictures"); import ed
from ed import say
tag = sys.argv[1]; out = ed.J + "/out/pale"; os.makedirs(out, exist_ok=True); end = time.time() + 200
while not os.path.exists(ed.HELD):
    if time.time() > end: sys.exit("no editor")
    time.sleep(.3)
held = json.load(open(ed.HELD)); m = ed.Mcp(held["url"], held["token"])
def tryit(what, f):
    try: return f()
    except Exception as e: say(what, "FAILED", str(e)[:500])
try:
    time.sleep(3); level = ed.J + "/ponds/scene/still.level"
    o = m.call("editor_open_file", path=level); level = o["opened"]; say(o); time.sleep(6)
    say("window", ed.resize(held["pid"], 2400, 1332)[2:]); tryit("keep", lambda: m.call("level_editor_set_keep_rendering", keep=True, file_path=level))
    say(tryit("camera", lambda: m.call("level_editor_set_camera", x=1.5, y=1.2, z=4.5, yaw=-0.35, pitch=-0.4, file_path=level)))
    t = time.time()
    for s in (5, 15, 25):
        time.sleep(max(0, t + s - time.time()))
        say(s, tryit("shot", lambda: m.call("viewport_screenshot", path=f"{out}/{tag}-{s:02}.png", width=1920, height=1080, viewport=level, timeout_seconds=60)))
    say(tryit("camera is", lambda: m.call("level_editor_get_camera", file_path=level))); say(json.dumps(tryit("problems", lambda: m.call("problems_list")))[:1200])
finally: open(ed.END, "w").close()
