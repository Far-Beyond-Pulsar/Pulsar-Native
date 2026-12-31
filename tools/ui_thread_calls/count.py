"""Runs an editor on a copy of a project through its MCP server and counts the
blocking calls it reports on the UI thread. For one measurement job; not merged."""
import collections, glob, json, os, re, shutil, subprocess, sys, tempfile, time, urllib.request

exe, source, out = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(out, exist_ok=True)
project = os.path.join(tempfile.mkdtemp(), "project")
shutil.copytree(source, project, ignore=shutil.ignore_patterns("target", "screenshots", "profiling"))
data = os.path.join(os.environ["APPDATA"], "Pulsar", "Pulsar_Engine", "data")
env = dict(os.environ, PULSAR_MCP="1", PULSAR_OFFSCREEN_WINDOWS="1")
log = open(os.path.join(out, "editor.out"), "wb")
editor = subprocess.Popen([exe, "--skip-compatibility-notice", "--project-path", project],
                          stdout=log, stderr=log, env=env)
number = 0

def rpc(method, params):
    global number
    number += 1
    body = json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params}).encode()
    request = urllib.request.Request(endpoint["url"], body, {
        "Authorization": "Bearer " + endpoint["token"], "Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=180) as answer:
        return json.loads(answer.read())

def call(name, **arguments):
    answer = rpc("tools/call", {"name": name, "arguments": arguments})
    print(name, json.dumps(arguments), json.dumps(answer)[:300], flush=True)
    return answer

try:
    path = os.path.join(data, "mcp", f"endpoint-{editor.pid}.json")
    end = time.time() + 300
    while not os.path.exists(path):
        if editor.poll() is not None or time.time() > end:
            sys.exit("the editor gave no MCP address")
        time.sleep(1)
    time.sleep(2)
    endpoint = json.load(open(path, encoding="utf-8"))
    time.sleep(60)  # the level opens
    call("level_editor_query_scene")
    assets = glob.glob(os.path.join(project, "**", "*.class"), recursive=True)[:3]
    for kind in ("*.pmat", "*.material", "*.widget", "*.fbx"):
        assets += glob.glob(os.path.join(project, "**", kind), recursive=True)[:2]
    for asset in assets:
        call("editor_open_file", path=asset)
        time.sleep(10)
    call("level_editor_play_control", action="play")
    time.sleep(240)  # the game builds and runs
    call("level_editor_query_scene")
    call("level_editor_play_control", action="stop")
    time.sleep(10)
    call("level_editor_save_scene")
    time.sleep(10)
    tasks = call("tasks_list", status="failed", title="Blocking call")
    json.dump(tasks, open(os.path.join(out, "tasks.json"), "w"), indent=1)
finally:
    if editor.poll() is None:
        editor.kill()
    editor.wait(30)
    sites = collections.Counter()
    for name in glob.glob(os.path.join(data, "logs", "*", "engine.log")):
        if os.path.getmtime(name) < os.path.getmtime(log.name) - 3600:
            continue
        for line in open(name, encoding="utf-8", errors="replace"):
            found = re.search(r"(\S+) was called on the UI thread at (.+?) \(\d+ time", line)
            if found:
                sites[found.groups()] += 1
    with open(os.path.join(out, "sites.txt"), "w", encoding="utf-8") as report:
        print(f"{len(sites)} call sites in the log", file=report)
        for (what, place), count in sites.most_common():
            print(f"{count}x {what} at {place}", file=report)
    print(open(os.path.join(out, "sites.txt"), encoding="utf-8").read())
