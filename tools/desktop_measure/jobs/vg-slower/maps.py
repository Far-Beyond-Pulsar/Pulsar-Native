# maps.py <examples dir>: a local edit, never committed: the museum without ray queries, its sun asking for a shadow map
import sys
def sub(p,old,new,first=False):
    s=open(p,encoding="utf-8",newline="").read(); n=s.count(old); assert n==1 or (first and n>=1),(p,old,n)
    open(p,"w",encoding="utf-8",newline="").write(s.replace(old,new,1))
d=sys.argv[1]
sub(d+"/vg_stress.rs",'application_name: "Helio VG Museum".into(),','application_name: "Helio VG Museum".into(), hardware_ray_queries: false,')
p=d+"/v3_demo_common.rs"; s=open(p,encoding="utf-8",newline="").read()
i=s.index("pub fn directional_light("); j=s.index("\n}",i); f=s[i:j]; assert f.count("shadow_index: u32::MAX,")==1
open(p,"w",encoding="utf-8",newline="").write(s[:i]+f.replace("shadow_index: u32::MAX,","shadow_index: 0,")+s[j:])
