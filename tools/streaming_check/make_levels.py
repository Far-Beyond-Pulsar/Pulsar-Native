"""TEST ONLY. Makes the check's projects: `make_levels.py <checkout> <projects folder>`.

B is a generated level of 20,000 objects on 3 x 3 km (b_off, b_on: the same level with streaming off and on),
a22_on the shipped cathedral with streaming on."""
import copy, json, os, random, shutil, sys
E = sys.argv[1] + '/assets'; P = sys.argv[2]
rd = lambda f: json.load(open(f, encoding='utf8'))

def project(name, level, meshes):
    d = f'{P}/{name}'
    if os.path.exists(d): sys.exit(f'{d} exists already: give a new folder')
    for sub in ('Pulsar', 'scene', 'assets/meshes/cathedral', 'assets/meshes/primitives'): os.makedirs(f'{d}/{sub}')
    open(d + '/Pulsar.toml', 'w').write('# streaming check\n')
    json.dump({'startup_level': 'scene/default.level', 'window': {'title': 'Streaming check', 'width': 1600, 'height': 900,
               'present_mode': 'immediate'}}, open(d + '/Pulsar/project.json', 'w'), indent=1)
    json.dump(level, open(d + '/scene/default.level', 'w', encoding='utf8'))
    for m in meshes: shutil.copy(f'{E}/{m}', f'{d}/assets/{m}')

def streaming(level, on):
    level = copy.deepcopy(level); ws = level.setdefault('world_settings', {}) or {}
    if on: ws['level_streaming'] = True
    level['world_settings'] = ws
    return level

cath = rd(E + '/default.level')
allm = [f'meshes/cathedral/{f}' for f in os.listdir(E + '/meshes/cathedral')] + ['meshes/primitives/SM_Cube.fbx']
# The shipped level is version 2.1 (world-space transforms), which never streams. All its parents stand at the
# origin without rotation or scale, so 2.2 (parent-relative) describes the same level.
objs = {o['id']: o for o in cath['objects']}
for o in cath['objects']:
    if o['parent']: assert objs[o['parent']]['transform'] == {'position': [0.0] * 3, 'rotation': [0.0] * 3, 'scale': [1.0] * 3}
project('a22_on', dict(streaming(cath, True), version='2.2'), allm)

play = {o['id']: o for o in rd(E + '/examples/physics_playground/scene/default.level')['objects']}
rng = random.Random(20261222)
sun, sky = copy.deepcopy(play['sun']), copy.deepcopy(play['sky'])
mesh_c = copy.deepcopy(play['ground']['component_instances'][0])
light_c = copy.deepcopy(sun['component_instances'][0])
def obj(id, pos, yaw, scale, comp, typ='Empty'):
    return {'id': id, 'name': id, 'object_type': typ, 'visible': True, 'locked': False, 'parent': None, 'children': [],
            'transform': {'position': pos, 'rotation': [0.0, yaw, 0.0], 'scale': scale}, 'scene_path': id, 'props': {},
            'component_instances': [comp]}
def mesh(asset, color, rough):
    c = copy.deepcopy(mesh_c); c['data']['mesh_asset'] = asset
    c['data']['legacy_material_override'].update(base_color=color + [1.0], emissive_color=color, roughness=rough)
    return c
KINDS = [('limestone', 30, [.53, .47, .37]), ('oak', 14, [.33, .2, .1]), ('marble', 12, [.75, .74, .7]), ('wax', 12, [.85, .8, .65]),
         ('basalt', 8, [.1, .11, .13]), ('flame', 8, [.9, .45, .1]), ('glass_amber', 4, [.9, .55, .1]), ('glass_blue', 4, [.1, .25, .8]),
         ('glass_red', 4, [.8, .1, .1]), ('glass_green', 4, [.1, .6, .2])]
N, STEP = 142, 21.2
objects = [sun, sky, obj('ground', [0.0, -0.5, 0.0], 0.0, [16.0, .005, 16.0], mesh('meshes/primitives/SM_Cube.fbx', [.42, .44, .4], .9))]
for i in range(N):
    for k in range(N):
        name, _, color = rng.choices(KINDS, [w for _, w, _ in KINDS])[0]
        s = round(rng.uniform(.18, .3), 3)
        p = [round((i - (N - 1) / 2) * STEP + rng.uniform(-1, 1), 3), 0.02, round((k - (N - 1) / 2) * STEP + rng.uniform(-1, 1), 3)]
        objects.append(obj(f'm_{i}_{k}', p, round(rng.uniform(0, 360), 2), [s, s, s], mesh(f'meshes/cathedral/{name}.mesh', color, .7)))
for n in range(500):
    c = copy.deepcopy(light_c); d = c['data']
    d['general']['light_type'] = 'Point'; d['intensity'].update(intensity=400.0)
    d['color']['color'] = [1.0, round(rng.uniform(.4, .9), 2), round(rng.uniform(.1, .8), 2), 1.0]
    d['attenuation']['range'] = 20.0; d['shadows']['cast_shadows'] = n % 10 == 0
    row = rng.randrange(N - 1); lane = 0 if n < 60 else rng.randrange(-70, 71)   # 60 of them along the flown lane
    p = [round((row - (N - 2) / 2) * STEP, 3), 3.5, round(lane * STEP + rng.choice([-5, 5]), 3)]
    objects.append(obj(f'l_{n}', p, 0.0, [1.0, 1.0, 1.0], c, {'Light': 'Point'}))
level = {'version': '2.2', 'objects': objects, 'world_settings': {}, 'metadata': {}, 'editor': {}}
used = [f'meshes/cathedral/{n}.mesh' for n, _, _ in KINDS] + ['meshes/primitives/SM_Cube.fbx']
for on in (0, 1): project(f'b_{"on" if on else "off"}', streaming(level, on), used)
print(len(objects), 'objects,', os.path.getsize(f'{P}/b_on/scene/default.level'), 'bytes')
