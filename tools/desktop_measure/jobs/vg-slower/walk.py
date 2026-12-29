# walk.py <examples dir>: a local edit, never committed: a moving shot prints the GPU times of every frame, renders each pose once and saves every 45th picture only
import sys
p=sys.argv[1]+"/vg_stress_capture.rs"; s=open(p,encoding="utf-8",newline="").read()
nl="\r\n" if "\r\n" in s else "\n"
def sub(a,b):
    global s
    assert s.count(a)==1,(a,s.count(a)); s=s.replace(a,b)
sub("if frame_now == 0 { settle_now } else { 2 }","if frame_now == 0 { settle_now } else { 1 }")
sub("last_generation = snap.generation;","last_generation = snap.generation;"+nl+'                    if frames_now > 1 { println!("FRAME {} {} {} {:?} {:?}", shot.name, frame_now, snap.generation, snap.total_gpu_ms, snap.passes.iter().filter_map(|p| p.gpu_ms.map(|m| (p.name, m))).collect::<Vec<_>>()); }')
sub("match self.save_image(s, &path, size, jpg.then_some(quality)) {","match if frames > 1 && frame % 45 != 0 { Ok(0) } else { self.save_image(s, &path, size, jpg.then_some(quality)) } {")
open(p,"w",encoding="utf-8",newline="").write(s)
