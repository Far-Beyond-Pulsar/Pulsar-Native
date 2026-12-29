import sys
p=sys.argv[1]; s=open(p,encoding='utf-8').read(); k='    if capture.upcoming() + 1 == capture.at() {\n'; assert s.count(k)==1,s.count(k)
s=s.replace(k,'    if let Some(reference) = renderer.offered(helio_pass_reference::REFERENCE_HANDLE) { reference.keep_tracing(true); }\n'+k)
open(p,'w',encoding='utf-8',newline='\n').write(s)
