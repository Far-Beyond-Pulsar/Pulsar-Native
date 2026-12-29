"""patch.py <renderer.rs>: adds `cpu_timings` beside `gpu_timings`, for the bench only."""
import sys
p = sys.argv[1]; s = open(p, encoding="utf-8", newline="").read(); a = "    /// The passes the frame's graph schedules:"
assert s.count(a) == 1
open(p, "w", encoding="utf-8", newline="").write(s.replace(a, """    /// The same frame's CPU milliseconds.
    pub fn cpu_timings(&self) -> Option<(f32, Vec<(&'static str, f32)>)> {
        let snapshot = self.inner.as_ref()?.scene.renderer.timing_snapshot();
        Some((snapshot.total_cpu_ms?, snapshot.passes.iter().filter_map(|p| Some((p.name, p.cpu_ms?))).collect()))
    }

""" + a))
