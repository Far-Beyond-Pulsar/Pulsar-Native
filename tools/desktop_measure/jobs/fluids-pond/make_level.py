import json,sys
s=json.load(open('assets/examples/voxel_planet/scene/default.level',encoding='utf-8'))
O={o['id']:o for o in s['objects']}; C=s['components']
def ob(i,p,r): return dict(id=i,name=i,object_type='Empty',transform=dict(position=p,rotation=r,scale=[1.0,1.0,1.0]),parent=None,visible=True,locked=False,props={})
def c(n,d): return dict(class_name=n,enabled=True,data=d)
def e(p,r,op,m=0): return dict(center=p,radius=r,shape='Sphere',op=op,material=m)
t=[x for x in C['voxel_planet'] if x['class_name']=='VoxelTerrainComponent'][0]['data']
t=dict(t,planet_radius=1200.0,features=[],materials=[],edits=dict(terrain=0,edits=[e([840.16805,840.16805,168.03361],10,'Add',3),e([847.16945,847.16945,169.43389],5,'Remove'),e([849.69544,842.58643,168.93201],1.6,'Remove'),e([858.53334,827.37515,167.29274],13,'Remove')]))
sun=O['voxel_sun']; sun['transform']['rotation']=[35.16409,-25.25578,-70.5225]
L=dict(version='2.2',objects=[ob('planet',[0.0]*3,[0.0]*3),ob('bowl',[846.18925,846.18925,169.23785],[8.04947,-3.33875,-45.0]),ob('pit',[852.8288,821.87764,166.18116],[7.98694,-3.39961,-46.05879]),sun,O['post_process']],components=dict(planet=[c('VoxelTerrainComponent',t),c('VoxelTerrainLayersComponent',dict(layers=[dict(kind='Plateau',height_m=0.0)],materials='Layered'))],bowl=[c('FluidBodyComponent',dict(size=[10,10],depth=5))],pit=[c('FluidBodyComponent',dict(size=[26,26],depth=8))],voxel_sun=C['voxel_sun'],post_process=C['post_process']),metadata={},world_settings={},editor=dict(camera=dict(position=[849.85845,833.60446,193.08087],yaw=0,pitch=0)))
json.dump(L,open(sys.argv[1],'w'))
