import sys
p=sys.argv[1]; s=open(p,encoding='utf-8').read()
if 'HELIO_REFERENCE_DUMP' in s: print('the example writes the sums itself'); sys.exit()
new=open('D:/pulsar-builds/jobs/dots/dump-walk.rs',encoding='utf-8').read(); i=new.index('        // `HELIO_REFERENCE_DUMP=<prefix>`'); j=new.index('\n        }\n',i)+len('\n        }\n'); b=new[i:j]
after=new[j:j+120].split('\n')[0]+'\n'; before=new[:i].rstrip('\n').split('\n')[-1]+'\n'
k=before+after
assert s.count(k)==1,(k,s.count(k)); s=s.replace(k,before+b+after); open(p,'w',encoding='utf-8',newline='\n').write(s); print('added the 13 lines that write the sums')
