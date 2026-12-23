"""TEST ONLY. One run: `run.py <exe folder> <work folder> <b_off|b_on|a22_on> <timing|profile|cathedral> <run name>`.

The work folder holds projects/ (make_levels.py) and gets packed/, cache/ and out/<run name>/. Prints the result."""
import json, os, re, subprocess, sys, time
exe_dir, work, project, path, name = (os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]), *sys.argv[3:6])
EAST, WEST = 1.5707963267948966, -1.5707963267948966
third = [700, 1400, 2100]
PATHS = {
    'timing': (90, [
        dict(name='start', to=[-1400, 5, 0], hold=4, yaw=EAST, shot=True),
        dict(name='cross1', to=[1400, 5, 0], speed=100, hold=1, yaw=EAST, shot=True, shots_at=third),
        dict(name='back1', to=[-1400, 5, 0], speed=100, yaw=WEST, shots_at=third),
        dict(name='start_again', to=[-1400, 5, 0], hold=4, yaw=EAST, shot=True),
        dict(name='high', to=[0, 700, 0], hold=5, yaw=EAST, pitch=-1.5, shot=True),
        dict(name='edge_ground', to=[0, 5, 0], hold=4, yaw=EAST, shot=True)]),
    'profile': (90, [
        dict(name='start', to=[-1400, 5, 0], hold=2, yaw=EAST),
        dict(name='cross1', to=[1400, 5, 0], speed=100, hold=3, yaw=EAST, shot=True)]),
    'cathedral': (45, [dict(name='start', to=[0.139, 6.0, 12.817], hold=45, yaw=0.02, pitch=-0.29, shot=True)]),
}
exe = os.path.join(exe_dir, 'streaming_check' + ('.exe' if os.name == 'nt' else ''))
source, packed, out = (os.path.join(work, *p) for p in (('projects', project), ('packed', project), ('out', name)))
os.makedirs(out)  # a run never writes over an older one
if not os.path.isdir(os.path.join(packed, 'Content')):
    with open(os.path.join(out, 'pack.log'), 'wb') as log:
        subprocess.run([exe, 'pack', source, packed], cwd=exe_dir, stdout=log, stderr=log, check=True)
settle, legs = PATHS[path]
script = os.path.join(out, 'script.json')
json.dump({'out': out, 'settle_limit': settle, 'legs': legs}, open(script, 'w'))
env = dict(os.environ, PULSAR_STREAMING_CHECK=script, PULSAR_FRAME_STATS='5', PULSAR_BACKGROUND_WINDOWS='1',
           PULSAR_ASSET_CACHE=os.path.join(work, 'cache', project), STREAMING_CHECK_PROJECT=source)
if path == 'profile': env.update(PULSAR_PROFILE='1', PULSAR_PROFILER_DIR=os.path.join(out, 'prof'))
began = time.time()
with open(os.path.join(out, 'game.log'), 'wb') as log:
    game = subprocess.Popen([exe, '--content', os.path.join(packed, 'Content')], cwd=exe_dir, env=env, stdout=log, stderr=log)
    try: code = game.wait(600)
    except subprocess.TimeoutExpired: game.kill(); code = 'stopped after 600 s'
print(f'{name}: {project} {path}, exit {code}, {time.time() - began:.0f} s')

log = open(os.path.join(out, 'game.log'), encoding='utf8', errors='replace').read()
for line in log.splitlines():
    if re.search(r'CHECK (level|everything|objects)|Level split|Engine device', line): print('  ', line[:260])
print('   errors', len(re.findall(r'\bERROR\b', log)), 'warnings', len(re.findall(r'\bWARN\b', log)))

def table(file):
    lines = open(os.path.join(out, file)).read().split('\n')
    head = lines[0].split(',')
    return [dict(zip(head, line.split(','))) for line in lines[1:] if line]
def spread(values):
    v = sorted(values)
    if not v: return 'none'
    at = lambda q: v[min(len(v) - 1, int(q * len(v)))]
    return f'median {at(.5):.2f}  p95 {at(.95):.2f}  p99 {at(.99):.2f}  worst {v[-1]:.2f}  (n {len(v)})'
frames, ticks = table('frames.csv'), table('ticks.csv')
for leg in dict.fromkeys(f['leg'] for f in frames):
    if leg == 'settle': continue
    for moving in '10':
        rows = [f for f in frames if (f['leg'], f['moving'], f['disturbed']) == (leg, moving, '0')]
        if len(rows) < 10: continue
        print(f'   {leg} {"moving" if moving == "1" else "still"}: frame ms {spread(float(f["period_ms"]) for f in rows)}')
        if moving == '1':
            print(f'      gpu ms {spread(float(f["gpu_ms"]) for f in rows)}')
            for stage in ('scene_lock', 'step_scene', 'prepare', 'record_submit', 'acquire', 'copy_present'):
                print(f'      {stage} {spread(float(f[stage]) for f in rows)}')
            t = [k for k in ticks if k['leg'] == leg]
            print(f'      streaming per tick ms {spread(float(k["stream_ms"]) for k in t)}')
            missing = [float(k['missing_m']) for k in t if float(k['missing_m']) >= 0]
            if missing: print(f'      nearest missing cell: {min(missing):.0f} m at the least')
