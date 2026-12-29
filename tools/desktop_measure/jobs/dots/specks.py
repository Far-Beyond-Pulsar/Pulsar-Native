"""specks.py <picture>...: soft spots. The picture is averaged to blocks of 6 px; a spot is a block that is the highest of its 3x3 and brighter than all 8 blocks 3 away by over a share of its own value (LOW, HIGH). Blocks with clipped surroundings are left out. BOX=x0,y0,x1,y1"""
import sys,os; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
x0,y0,x1,y1=map(int,os.environ['BOX'].split(',')); K=6; lo,hi=[float(v) for v in os.environ.get("AT",".06,.15").split(",")]; ABS="ABS" in os.environ
for p in sys.argv[1:]:
    w,h,b,R=read(p); L=[]
    for y in range(y0,y1-K+1,K):
        s=[0]*((x1-x0)//K)
        for q in R[y:y+K]:
            for i in range(len(s)):
                o=(x0+i*K)*b; z=q[o:o+K*b]; s[i]+=sum(z) if b==3 else sum(z)-sum(z[3::4])
        L.append([v/(K*K*3) for v in s])
    n=a=c=0
    for y in range(3,len(L)-3):
        for x in range(3,len(L[0])-3):
            m=max(L[y+j][x+i] for i,j in ((3,0),(-3,0),(0,3),(0,-3),(2,2),(-2,2),(2,-2),(-2,-2))); v=L[y][x]
            if m>248: continue
            n+=1
            if v<max(L[y+j][x+i] for j in(-1,0,1) for i in(-1,0,1)): continue
            d=(v-m)/(1 if ABS else max(m,1)); a+=d>lo; c+=d>hi
    f=[v for l in L for v in l]; print(f"{'/'.join(p.split('/')[-3:]):42} mean {sum(f)/len(f):6.1f} | spots over {lo:g}: {a:4d}, over {hi:g}: {c:4d}, in {n} blocks")
