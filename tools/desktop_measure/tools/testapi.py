"""testapi.py on|off <crate or plugin folder...>: makes the tests in these folders run on the graphics API that WGPU_BACKEND names ("on"), or puts the files back with git ("off"). Many tests make their device without reading WGPU_BACKEND, and then the first API is taken, which is Vulkan. Only while a measurement builds; never committed."""
import sys,os,subprocess
A=(("wgpu::Instance::new(descriptor)","wgpu::Instance::new(descriptor.with_env())"),("helio_core::wgpu_instance_descriptor())","helio_core::wgpu_instance_descriptor().with_env())"),("wgpu::InstanceDescriptor::new_without_display_handle())","wgpu::InstanceDescriptor::new_without_display_handle_from_env())"),("wgpu::Instance::default()","wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())"))
how,*where=sys.argv[1:]; n=0; left=[]
for w in where:
    git=lambda *a: subprocess.run(["git","-C",w,*a],check=True,capture_output=True,text=True,encoding="utf-8").stdout
    files=[f for f in git("ls-files","--","*.rs").split("\n") if f and ("test" in f or f.endswith("src/lib.rs"))]
    for f in files:
        p=os.path.join(w,f); s=open(p,encoding="utf-8",newline="").read()
        if how=="off":
            if "with_env())" in s or "_from_env())" in s: git("checkout","-q","--",f); os.utime(p); n+=1
            continue
        t=s
        for a,b in A: t=t.replace(a,b)
        if t!=s: open(p,"w",encoding="utf-8",newline="").write(t); n+=1
        if "Instance::new(" in t and "env" not in t: left.append(f)
print(how,n,"files",("; still their own way: "+", ".join(left)) if left else "")
