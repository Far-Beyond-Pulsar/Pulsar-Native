"""woodsun.py <level> <flight.json>: a copy of the level whose sun stands as the flight program's (40 degrees over the place of after_near; in the level as it is that place is on the night side), and a camera flight standing there"""
import json,sys,math
p=sys.argv[1]; assert '/projects/earth-sea2/C/' in p or '/projects/earth-sea2/D/' in p
eye=(3823653.6267219633,-3052407.1358218547,4081218.6954040485); f=(0.9478961720802885,-0.24673090655795948,-0.20153586952357555)
n=lambda v:(lambda l:tuple(x/l for x in v))(math.sqrt(sum(x*x for x in v))); dot=lambda a,b:sum(x*y for x,y in zip(a,b)); deg=math.degrees
up=n(eye); s=n((.35,.75,.45)); lv=n(tuple(a-u*dot(s,up) for a,u in zip(s,up))); e=math.radians(40); t=n(tuple(a*math.cos(e)+u*math.sin(e) for a,u in zip(lv,up)))
def sun(r): a,b=math.radians(r[0]),math.radians(r[1]); return (math.sin(a)*math.sin(b),math.cos(a),math.sin(a)*math.cos(b))  # Ry*Rx turning +Y, the way to the sun
d=json.load(open(p,encoding='utf-8')); o=[x for x in d['objects'] if x['id']=='voxel_sun'][0]['transform']; old=o['rotation']; print('sun over the place in the level as it is: %.1f degrees'%deg(math.asin(dot(sun(old),up))),old)
o['rotation']=[deg(math.acos(t[1])),deg(math.atan2(t[0],t[2])),0.0]; print('now %.1f degrees'%deg(math.asin(dot(sun(o['rotation']),up))),o['rotation'],'off by',max(abs(a-b) for a,b in zip(sun(o['rotation']),t)))
if '/D/' in p:  # metered exposure, as the voxel thread asked; the override switch is on so that the setting counts
    c=[x for x in d['components']['post_process'] if x['class_name']=='PostProcessVolumeComponent'][0]['data']; c['exposure_mode']='Auto'; c['exposure_max']=10.0; c['override_exposure']=True; print('exposure:',{k:v for k,v in c.items() if 'exposure' in k})
json.dump(d,open(p,'w',encoding='utf-8',newline='\n'),indent=2); f=n(f); k=dict(x=eye[0],y=eye[1],z=eye[2],yaw=math.atan2(f[0],-f[2]),pitch=math.asin(f[1]))
json.dump({'keys':[dict(k,seconds=0),dict(k,seconds=20)],'captures':[12,18],'step_seconds':1/60},open(sys.argv[2],'w'),indent=1); print(k)
