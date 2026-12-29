"""mean.py <folder of f_*.png> <out.npz>: the kit's mean.py with the standard library only (no numpy or Pillow on this PC): the pictures' mean and standard error in linear light, at half size, in the same .npz layout (mean, error as float16 of height x width x 3, pictures)."""
import glob,sys,struct,zipfile,array,math
sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
from multiprocessing import Pool
L=[(v/255/12.92 if v/255<=.04045 else ((v/255+.055)/1.055)**2.4)/4 for v in range(256)]
def one(f):
    w,h,b,A=read(f); w=w//2*2; h=h//2*2; o=array.array('d',bytes(8*(h//2)*(w//2)*3)); W=w//2*3
    for y in range(0,h,2):
        for c in range(3):
            p=[L[v] for v in A[y][c:w*b:b]]; q=[L[v] for v in A[y+1][c:w*b:b]]
            o[y//2*W+c:(y//2+1)*W:3]=array.array('d',[a+d+e+g for a,d,e,g in zip(p[::2],p[1::2],q[::2],q[1::2])])
    return h//2,w//2,o
def npy(shape,descr,data):
    s="{'descr': '%s', 'fortran_order': False, 'shape': %s, }"%(descr,shape); s+=' '*(63-(len(s)+10)%64)+'\n'; return b'\x93NUMPY\x01\x00'+struct.pack('<H',len(s))+s.encode()+data
if __name__=='__main__':
    files=sorted(glob.glob(sys.argv[1]+'/f*.png')); n=len(files); t=s=None
    if not n: sys.exit('no pictures in '+sys.argv[1])
    with Pool(8) as P:
        for h,w,o in P.imap(one,files):
            t=o if t is None else array.array('d',map(float.__add__,t,o)); q=[v*v for v in o]; s=q if s is None else [a+b for a,b in zip(s,q)]
    m=[v/n for v in t]; e=[math.sqrt(max(a/n-b*b,0)/max(n-1,1)) for a,b in zip(s,m)]; f='<%de'%len(m)
    with zipfile.ZipFile(sys.argv[2],'w',zipfile.ZIP_DEFLATED) as z: z.writestr('mean.npy',npy((h,w,3),'<f2',struct.pack(f,*m))); z.writestr('error.npy',npy((h,w,3),'<f2',struct.pack(f,*e))); z.writestr('pictures.npy',npy((),'<i8',struct.pack('<q',n)))
    print(sys.argv[2],n,'pictures, mean',sum(m)/len(m),'standard error, mean',sum(e)/len(e))
