"""preexposure-run.py <build log> <root of the crates> <kept folder> <dx12/vulkan> <out folder> [name...]: runs every test program a `cargo test --no-run` log names (only the named ones and those of the named crates, if given; <program>:<test>,<test> runs single tests), each in its crate's folder on that graphics API, and prints one line a program and its failed tests. Inside gpu.sh."""
import sys,os,re,subprocess,time
log,root,kept,api,out,*words=sys.argv[1:]
os.makedirs(out,exist_ok=True)
crates={}
for d,ds,fs in os.walk(root):
    ds[:]=[x for x in ds if x not in('target','.git','node_modules')]
    if 'Cargo.toml' in fs:
        m=re.search(r'^\s*name\s*=\s*"([^"]+)"',open(os.path.join(d,'Cargo.toml'),encoding='utf8',errors='replace').read(),re.M)
        if m: crates.setdefault(m[1].replace('-','_'),d)
libdir=subprocess.run(['rustc','--print','target-libdir'],capture_output=True,text=True).stdout.strip()
env=dict(os.environ,WGPU_BACKEND=api); env.pop('VK_LOADER_DRIVERS_DISABLE',None)
if api!='vulkan': env['VK_LOADER_DRIVERS_DISABLE']='*'
env['PATH']=os.pathsep.join([os.path.abspath(kept),libdir,env['PATH']])
# Named on the command line they do run.
SLOW={'fxc':'compiles for over 20 minutes and uses no graphics card, run it by name through build.sh','chunks':'compares whole planets on the processor for over 15 minutes, run single tests of it with chunks:<test>'}
runs=re.findall(r'Executable (\S+) ?(\S*) \((.*?\.exe)\)',open(log,encoding='utf8',errors='replace').read())
names=dict((w.split(':',1)+[''])[:2] for w in words); crate=last=None; bad=0
for a,b,exe in runs:
    n=os.path.basename(exe).rsplit('-',1)[0]
    if a=='unittests': crate=n; last=crates.get(n)
    if n in SLOW and n not in names: print('-- ',n,'left out:',SLOW[n]); continue
    if names and n not in names and crate not in names: continue
    if a=='unittests': cwd=last
    else:
        cwd=last if last and os.path.exists(os.path.join(last,a)) else next((d for d in crates.values() if os.path.exists(os.path.join(d,a))),None)
    if not cwd: print('??',n,a); continue
    exe=os.path.join(os.path.abspath(kept),os.path.basename(exe))
    t=time.time(); f=os.path.join(out,f'{n}-{api}.txt')
    with open(f,'w') as o:
        try: r=subprocess.run([exe,*filter(None,names.get(n,'').split(',')),'--nocapture','--test-threads=1'],cwd=cwd,env=env,stdout=o,stderr=subprocess.STDOUT,timeout=600).returncode
        except subprocess.TimeoutExpired: r='timeout'
    s=open(f,encoding='utf8',errors='replace').read()
    res=re.findall(r'test result: (.*?); finished',s); skip=len(re.findall(r'skipp',s))
    print(f"{'ok ' if r==0 else 'BAD'} {n}: {res[-1] if res else 'exit '+str(r)} {time.time()-t:.0f}s"+(f' ({skip} skip lines)' if skip else ''),flush=True)
    if r!=0:
        bad+=1
        i=s.rfind('\nfailures:\n'); print('   ',s[i+11:].strip()[:900].replace('\n','\n    ') if i>=0 else s[-900:],flush=True)
print('programs that failed:',bad)
