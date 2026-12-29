# blocks.py <folder of NN-J.png, five pictures a visit> : looks for lost render-target writes. For every visit: the per-pixel median of its five pictures; then, for each picture, blocks of 8x8, 4x8, 8x4 (and twice that,
# since the scene is drawn at half size and enlarged) in which nearly every pixel differs from the median, far more than the ring around the block does. Every alignment is tried: real lost blocks pile up at one, noise spreads over all.
import sys, os, glob, collections
from PIL import Image, ImageChops as C, ImageDraw
def med5(a,b,c,d,e): # median of five, by minima and maxima
    lo,hi=C.darker,C.lighter; f=hi(lo(a,b),lo(c,d)); g=lo(hi(a,b),hi(c,d)); return hi(lo(e,hi(f,g)),lo(f,g))
def run(D):
    V=collections.defaultdict(list); total=collections.Counter(); byphase=collections.defaultdict(collections.Counter); ex=[]
    for f in sorted(glob.glob(os.path.join(D,'*.png'))): V[os.path.basename(f)[:2]].append(f)
    n=0
    for v,F in V.items():
        if len(F)!=5: print('visit',v,'has',len(F),'pictures, left out'); continue
        P=[]
        for f in F:
            i=Image.open(f).convert('RGB'); w,h=i.size; P.append(i.crop((0,int(h*.27),int(w*.745),int(h*.965))))   # the viewport below its toolbar
        M=med5(*P)
        for k,p in enumerate(P):
            n+=1; d=C.difference(p,M); r,g,b=d.split(); x=C.lighter(C.lighter(r,g),b); hot=x.point(lambda z:255 if z>=8 else 0)
            if hot.getbbox() is None: continue
            W,H=hot.size
            for bw,bh in ((8,8),(4,8),(8,4),(16,16),(8,16)):
                for ox in range(bw):
                    for oy in range(bh):
                        q=hot.crop((ox,oy,ox+(W-ox)//bw*bw,oy+(H-oy)//bh*bh)).reduce((bw,bh)); full=q.point(lambda z:255 if z>=242 else 0)
                        if full.getbbox() is None: continue
                        a=q.load(); u=full.load(); X,Y=q.size; bb=full.getbbox()
                        for yy in range(bb[1],bb[3]):
                            for xx in range(bb[0],bb[2]):
                                if u[xx,yy] and 0<xx<X-1 and 0<yy<Y-1:
                                    ring=[a[xx+s,yy+t] for s in(-1,0,1) for t in(-1,0,1) if s or t]
                                    if sorted(ring)[4]<64: byphase[(bw,bh)][(ox,oy)]+=1; ex.append((v,k,bw,bh,ox+xx*bw,oy+yy*bh))
    print(n,'pictures in',len(V),'visits')
    for s,c in byphase.items():
        t=sum(c.values()); top=c.most_common(3); print(f'{s[0]}x{s[1]}: {t} blocks over all {s[0]*s[1]} alignments, most at one alignment {top}')
    if not byphase: print('no block of any size stands out in any picture')
    print('first ones (visit, picture, width, height, x, y in the viewport crop):',ex[:12]); return ex
if __name__=='__main__': run(sys.argv[1])
