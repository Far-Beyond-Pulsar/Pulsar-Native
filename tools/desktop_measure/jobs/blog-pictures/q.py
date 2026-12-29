import json,sys; sys.path.insert(0,"D:/pulsar-builds/jobs/blog-pictures"); import ed
h=json.load(open(ed.HELD)); m=ed.Mcp(h["url"],h["token"])
for t in m.rpc("tools/list",{})["tools"]:
    if t["name"] in ("level_editor_play_control","level_editor_set_keep_rendering","level_editor_query_scene","editor_open_file"): print(t["name"], json.dumps(t["inputSchema"])[:600])
