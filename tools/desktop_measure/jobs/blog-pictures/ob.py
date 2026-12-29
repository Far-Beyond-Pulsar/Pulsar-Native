import json,sys
s=json.load(open(sys.argv[1],encoding="utf-8")); print(list(s))
for o in s["objects"]:
    if o["id"] in sys.argv[2:]: print(json.dumps(o)[:3500])
print(json.dumps(s.get("world_settings")), json.dumps(s.get("editor")))
