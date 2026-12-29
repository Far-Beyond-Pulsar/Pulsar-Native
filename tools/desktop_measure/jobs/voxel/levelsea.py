"""levelsea.py <level>...: the objects and component classes of a level, and every place its text says sea, ocean or water"""
import json,sys
for p in sys.argv[1:]:
    d=json.load(open(p,encoding='utf-8')); print('##',p.replace(chr(92),'/').split('/')[-1],list(d))
    def walk(x,path):
        if isinstance(x,dict):
            for k,v in x.items():
                if any(w in k.lower() for w in ('sea','ocean','water')): print('  key',path+'/'+k,'=',json.dumps(v)[:300])
                walk(v,path+'/'+k)
        elif isinstance(x,list):
            for i,v in enumerate(x): walk(v,f'{path}[{i}]')
        elif isinstance(x,str) and any(w in x.lower() for w in ('sea','ocean','water')): print('  text',path,'=',x[:120])
    walk(d,'')
    for o in d['objects']: print('  object',o['id'],o['object_type'])
    for k in d:
        if k not in('version','objects'): print('  ',k,json.dumps(d[k])[:160])
