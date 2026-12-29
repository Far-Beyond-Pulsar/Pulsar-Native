import json,sys
for n in sys.argv[1:]:
    s=json.load(open(n,encoding="utf-8"))
    print("==",n,[ (o["id"],o["transform"]["position"],o.get("parent")) for o in s["objects"]])
    for k,v in s["components"].items():
        for c in v: print(k,"|",c["class_name"],json.dumps(c["data"])[:600])
    print({k:v for k,v in s.items() if k not in("objects","components")})
