import json,sys
a,b=[json.load(open(p,encoding='utf-8')) for p in sys.argv[1:3]]
def d(x,y,p=''):
    if type(x)!=type(y): print(p,x,y); return
    if isinstance(x,dict):
        for k in sorted(set(x)|set(y)): d(x.get(k),y.get(k),p+'/'+k)
    elif isinstance(x,list) and len(x)==len(y):
        for i,(m,n) in enumerate(zip(x,y)): d(m,n,p+f'/{i}')
    elif x!=y: print(p,x,y)
d(a,b)
