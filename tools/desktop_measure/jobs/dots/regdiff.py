"""regdiff.py <main report> <branch report>: values of the same case side by side"""
import re,sys
def rd(p):
    d={};c=None
    for l in open(p,encoding='utf-8'):
        m=re.match(r'## (\S+) — (\S+)',l)
        if m: c=m[1]; d[c]={'verdict':(m[2],'','')}; continue
        q=[x.strip() for x in l.strip().strip('|').split('|')]
        if c and l.startswith('|') and len(q)==6 and q[0] not in('value','---'): d[c][q[0]]=(q[1],q[2],q[5].strip('*'))
    return d
A,B=map(rd,sys.argv[1:3])
print(open(sys.argv[1],encoding='utf-8').read().split('\n')[2])
for c in B:
    print('##',c,'main',A.get(c,{}).get('verdict',('missing',))[0],'branch',B[c]['verdict'][0])
    for k in B[c]:
        if k=='verdict': continue
        a=A.get(c,{}).get(k,('-','-','-')); b=B[c][k]; f='  <<<' if a[2]!=b[2] else ''
        print(f'  {k:28} main {a[0]:>9} {a[2]:7} branch {b[0]:>9} {b[2]:7} stored {b[1]}{f}')
