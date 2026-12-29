"""levelcheck.py <project>: for the 8 test levels, the Sky object's rotation and the referenced files that are missing. Reads only."""
import json,os,sys
R=sys.argv[1]; have=set()
for d,ds,fs in os.walk(R):
    if os.path.basename(d)=='target': ds[:]=[]; continue
    for f in fs: have.add(os.path.relpath(os.path.join(d,f),R).replace(os.sep,'/').lower())
EXT=('.gltf','.glb','.mesh','.png','.jpg','.material','.fbx','.ktx2','.dds','.hdr','.exr','.mat','.bin','.skelmesh')
def st(o):
    if isinstance(o,str): yield o
    elif isinstance(o,dict):
        for v in o.values(): yield from st(v)
    elif isinstance(o,list):
        for v in o: yield from st(v)
for n in 'intel_sponza sponza intel_sponza_candles intel_sponza_flood intel_sponza_ivy intel_sponza_knight intel_jungle_ruins zeroday'.split():
    p=f'{R}/scene/{n}.level'
    if not os.path.exists(p): print(n,'NO LEVEL'); continue
    d=json.load(open(p,encoding='utf-8')); sky=[(o.get('id'),o['transform']['rotation']) for o in d.get('objects',[]) if o.get('name')=='Sky']
    refs={s.replace('\\','/').split('#')[0].lstrip('/') for s in st(d)}; refs={s for s in refs if s.lower().endswith(EXT)}
    miss=sorted(s for s in refs if s.lower() not in have)
    print(n,'objects',len(d.get('objects',[])),'sky',sky,'files',len(refs),'missing',len(miss),miss[:3])
