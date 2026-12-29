"""sets.py: makes projects/forest-ref/scene/forest_ref_sets.level from the owner's forest_ref_layout (read only): the same meshes, materials and places, but as mesh instance sets instead of stored foliage, because only sets reach the ray tracer and follow `mesh_instances.ray_instances`. Trees within 1000 m of the start camera, all of the ground cover. Also the camera's walk, walk.json, 1.7 m over the ground cover's bases."""
import struct,math,json,os
S=r"<the forest project>/scene/"; P=r"D:/pulsar-builds/projects/forest-ref/scene/"; EYE=(40.288,62.0); FAR=1000.0
def layer(n):
    b=open(S+n+".foliage","rb").read(); v,edge,nt,nc,ni,_=struct.unpack_from("<IfIIII",b,8); assert v==1; at=32; T=[]; R=[]
    for _ in range(nt):
        w=[]
        for _ in range(2): l,=struct.unpack_from("<I",b,at); w.append(b[at+4:at+4+l].decode()); at+=4+l
        T.append(w); at+=8; R.append([])
    at=(at+15)//16*16; I=at+nc*32
    for k in range(nc):
        cx,cz,first,cnt,y0,y1,top,e=struct.unpack_from("<iiIIffff",b,at+k*32); assert first>>30==0
        if math.hypot((cx+.5)*edge-EYE[0],(cz+.5)*edge-EYE[1])>FAR+91: continue
        for x,z,y,yaw,tx,tz,s,kind,var in struct.iter_unpack("<HHHHbbHHH",b[I+first*16:I+(first+cnt)*16]):
            p=((cx+x/65535)*edge,y0+y/65535*(y1-y0),(cz+z/65535)*edge)
            if math.hypot(p[0]-EYE[0],p[2]-EYE[1])>FAR: continue
            a,c,d=(math.radians(tx/127*30),yaw/65536*math.tau,math.radians(tz/127*30)); s/=2048
            ca,sa,cc,sc,cd,sd=math.cos(a),math.sin(a),math.cos(c),math.sin(c),math.cos(d),math.sin(d)
            # Rx(a) * Ry(c) * Rz(d), columns
            m=[[cc*cd,sa*sc*cd+ca*sd,-ca*sc*cd+sa*sd],[-cc*sd,-sa*sc*sd+ca*cd,ca*sc*sd+sa*cd],[sc,-sa*cc,ca*cc]]
            R[kind].append((p,[v*s for q in m for v in q],var&255))
    return T,R
def spread(v): return sum((v>>i&1)<<3*i for i in range(16))
def write(path,sets):
    table=b"";cells=b"";recs=b"";names=b"";nc=nr=0
    for name,rows in sets:
        lo=[min(r[0][i] for r in rows) for i in range(3)]; w=max(max(r[0][i] for r in rows)-lo[i] for i in range(3)) or 1
        rows.sort(key=lambda r:sum(spread(int((r[0][i]-lo[i])/w*65535))<<i for i in range(3))); c0=nc; t=name.encode()
        for i in range(0,len(rows),64):
            q=rows[i:i+64]; f=[struct.unpack("<3f",struct.pack("<3f",*r[0])) for r in q]
            cells+=struct.pack("<3fI3fI",*[min(p[k] for p in f) for k in range(3)],i,*[max(p[k] for p in f) for k in range(3)],len(q)); nc+=1
            for p,m,var in q:
                big=max(map(abs,m)); g,e=math.frexp(big); e-=g==.5; recs+=struct.pack("<3f9hbB",*p,*[round(v/2**e*32767) for v in m],e,var)
        recs=bytes(recs); table+=struct.pack("<8I",len(names),len(t),c0,nc-c0,nr,len(rows),0,0); names+=t; nr+=len(rows)
    a=64; b=a+len(table); c=b+len(cells); d=c+len(recs)
    open(path,"wb").write(b"PULMINS\0"+struct.pack("<4I4Q2I",2,len(sets),nc,nr,a,b,c,d,len(names),0)+table+cells+recs+names)
L=json.load(open(S+"forest_ref_layout.level",encoding="utf-8")); sets=[]; comps=[]; ground=[]
for n in ("forest_ref_layout_trees_cal","forest_ref_layout_ground_cover_ref2"):
    T,R=layer(n)
    for (mesh,mat),rows in zip(T,R):
        if not rows: continue
        if "grass" in mesh: ground=[r[0] for r in rows]
        comps.append({"class_name":"InstancedMeshComponent","enabled":True,"data":{"mesh_asset":mesh,"material_slots":json.loads(mat or '{"slots":[]}'),"instances":"scene/forest_ref_sets.meshinstances","set":len(sets),"virtual_geometry":True,"cast_shadows":True}}); sets.append((os.path.relpath(mesh,"scene").replace("\\","/"),rows)); print(len(rows),mesh)
write(P+"forest_ref_sets.meshinstances",sets)
drop={o["id"] for o in L["objects"] if o["name"].startswith("Stored foliage")}; like=next(o for o in L["objects"] if o["id"] in drop)
L["objects"]=[o for o in L["objects"] if o["id"] not in drop]; [L["components"].pop(i,None) for i in drop]
for i,c in enumerate(comps):
    k=f"object_{910000+i}"; m=os.path.basename(c["data"]["mesh_asset"])[:-5]; L["objects"].append({**like,"id":k,"name":"Set: "+m,"scene_path":"Set: "+m}); L["components"][k]=[c]
json.dump(L,open(P+"forest_ref_sets.level","w",encoding="utf-8"),indent=1)
# The walk: 5 m/s for 20 s along the start camera's look, which is (sin yaw, -cos yaw) or its mirror: see walk.txt
yaw=L["editor"]["camera"]["yaw"]; K=[]
for t in range(0,21):
    x=EYE[0]+math.sin(yaw)*5*t; z=EYE[1]-math.cos(yaw)*5*t; near=sorted(ground,key=lambda p:(p[0]-x)**2+(p[2]-z)**2)[:6]
    K.append({"seconds":t,"x":x,"y":sum(p[1] for p in near)/6+1.7,"z":z,"yaw":yaw,"pitch":0.0})
ys=[k["y"] for k in K]
for i,k in enumerate(K): q=ys[max(0,i-2):i+3]; k["y"]=round(sum(q)/len(q),3)
json.dump({"keys":K},open(r"D:/pulsar-builds/jobs/forest/walk.json","w")); print("heights",[k["y"] for k in K])
