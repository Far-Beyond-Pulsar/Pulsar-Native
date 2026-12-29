"""diagraw.py: raw light at frame 600 over the path tracer's mean, by parts of the bar, and the brightest raw value; without each part's brightest 2%"""
import struct,array,sys,glob,os
B={'door':(2130,520,2230,900),'panelling':(1700,860,1880,950),'bar front':(150,900,500,1050),'red wall':(1130,420,1340,520)}
D='D:/pulsar-builds/results/dots/'
def load(p):
    d=open(p,'rb').read(); w,h=struct.unpack('<II',d[:8]); a=array.array('f'); a.frombytes(d[8:]); return w,h,a
def part(o,b,cut):
    w,h,a=o; x0,y0,x1,y1=[int(q*w/2240) for q in b]; v=sorted(a[4*(y*w+x)+1]/a[4*(y*w+x)+3] for y in range(y0,min(y1,h)) for x in range(x0,min(x1,w)) if a[4*(y*w+x)+3])
    n=int(len(v)*cut); return sum(v[:n])/n
R=load(D+'spots-efcfe2ee5/view250-pt-600_reference.f32'); ref={k:part(R,b,1) for k,b in B.items()}
print('%-34s'%'',*['%9s'%k for k in B],' brightest')
F=[('main',D+'spots-efcfe2ee5/view250-pt-600'),('839d72987',D+'spots/view250-pt-600'),('4364fefde',D+'spots-4364fefde/view250-pt-600'),('6803e49b2',D+'spots-6803e49b2/view250-pt-600')]+[(os.path.basename(p)[:-len('-view250-600_realtime.f32')],p[:-len('_realtime.f32')]) for p in sorted(glob.glob(D+'diag/*-view250-600_realtime.f32'),key=lambda p:int(os.path.basename(p).split('-')[0]))]
for n,p in F:
    if n=='600': continue
    o=load(p+'_realtime.f32'); a=o[2]; print('%-34s'%n,*['%9.2f'%(part(o,b,.98)/ref[k]) for k,b in B.items()],'%10.0f'%max(a[i+1]/a[i+3] for i in range(0,len(a),4) if a[i+3]))
