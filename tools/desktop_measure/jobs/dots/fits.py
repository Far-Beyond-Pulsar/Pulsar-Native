"""fits.py <files>: how often each block of a switch file occurs in 4364fefde's shaders (must be once)"""
import subprocess,sys
r='D:/pulsar-builds/slots/2/'; src={}
git=lambda g,*a: subprocess.run(['git','-C',g,*a],capture_output=True,text=True,encoding='utf-8').stdout
for p in ('plugins/vendor/gi','plugins/vendor/lights','crates/renderer/helio'):
    rev=git(r,'ls-tree','4364fefde',p).split()[2]
    for f in git(r+p,'ls-tree','-r','--name-only',rev).split():
        if f.endswith('.wgsl'): src[p+'/'+f]=git(r+p,'show',rev+':'+f).replace('\r\n','\n')
for n in sys.argv[1:]:
    B=[b.split('\n====\n')[0] for b in open('D:/pulsar-builds/jobs/dots/diag/'+n,encoding='utf-8').read().replace('\r\n','\n').split('<<<<\n')[1:]]
    c=[sum(t.count(o) for t in src.values()) for o in B]; print(n,len(B),'blocks, times found:',c)
