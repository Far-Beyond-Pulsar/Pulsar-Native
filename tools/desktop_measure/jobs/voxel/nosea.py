"""nosea.py <level>: takes the one WaterVolumeComponent off the planet of a copy of the level (the Earth without its sea)"""
import json,sys
p=sys.argv[1]; assert '/projects/earth-sea2/A/' in p or '/projects/earth-sea3/A/' in p; d=json.load(open(p,encoding='utf-8')); c=d['components']['voxel_planet']; k=[x for x in c if x['class_name']!='WaterVolumeComponent']
if len(k)==len(c)-1: d['components']['voxel_planet']=k; json.dump(d,open(p,'w',encoding='utf-8',newline='\n'),indent=2); print('sea taken off, components left:',[x['class_name'] for x in k])
elif len(k)==len(c): print('no sea in it already')
else: sys.exit('more than one water component')
