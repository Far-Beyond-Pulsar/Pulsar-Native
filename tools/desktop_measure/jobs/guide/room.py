"""room.py <run folder>...: the lantern room's 16 frames, blocks of 8 px of green (8-bit values): how far each frame is from the run's median, and pale discs (a block above the ring 3 blocks away by over 3 % and 6 %) in single frames and in the median (those stand). Standard library only."""
import sys,os; sys.path.insert(0,'D:/pulsar-builds/tools')
from pngx import read
from multiprocessing import Pool
O='D:/pulsar-builds/results/guide/room/'; K=8
def grid(p):
    w,h,b,R=read(p); return [[sum(sum(R[y+j][x*b+1:(x+K)*b:b]) for j in range(K))/64 for x in range(0,w,K)] for y in range(0,h,K)]
def spots(L):
    a=c=0
    for y in range(3,len(L)-3):
        for x in range(3,len(L[0])-3):
            m=max(L[y+j][x+i] for i,j in ((3,0),(-3,0),(0,3),(0,-3),(2,2),(-2,2),(2,-2),(-2,-2))); v=L[y][x]
            if m>245 or v<max(L[y+j][x+i] for j in(-1,0,1) for i in(-1,0,1)): continue
            d=v/max(m,1)-1; a+=d>.03; c+=d>.06
    return a,c
def run(n):
    F=[grid(f'{O}{n}/v250_{i}.png') for i in range(16)]; H,W=len(F[0]),len(F[0][0]); M=[[sum(sorted(f[y][x] for f in F)[7:9])/2 for x in range(W)] for y in range(H)]
    q=sorted(abs(f[y][x]-M[y][x])/max(M[y][x],1) for f in F for y in range(H) for x in range(W)); s=[spots(f) for f in F]
    return n,sum(map(sum,M))/H/W,100*sum(q)/len(q),100*q[int(.999*len(q))],100*q[-1],sum(a for a,_ in s)/16,sum(c for _,c in s)/16,*spots(M)
if __name__=='__main__':
    with Pool(3) as p:
        for r in p.imap(run,sys.argv[1:]): print('%-8s mean %.1f | frame from median: mean %.2f %%, 99.9th %.1f %%, highest %.0f %% | discs over 3 %% / 6 %%: a frame %.1f / %.1f, standing %d / %d'%r)
