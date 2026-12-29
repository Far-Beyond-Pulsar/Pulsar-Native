"""patch.py <acceleration.rs>: for one measurement build only (never committed): every build of an acceleration structure prints its time on the card, "BUILD tlas|blas <ns> <how many>". One tick is 1 ns under Vulkan on this card."""
import sys
p=sys.argv[1]; s=open(p,encoding="utf-8",newline="").read()
def put(a,b):
    global s
    assert s.count(a)==1,a; s=s.replace(a,b)
put("""        self.encoder
            .build_acceleration_structures(&entries, std::iter::empty::<&wgpu::Tlas>());
""","""        let clock = BuildClock::start(&self.manager.device, self.encoder);
        self.encoder
            .build_acceleration_structures(&entries, std::iter::empty::<&wgpu::Tlas>());
        clock.end(self.encoder, "blas", entries.len());
""")
put("""        encoder.build_acceleration_structures(
            std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(),
            std::iter::once(tlas_ref),
        );
""","""        let clock = BuildClock::start(&self.device, encoder);
        encoder.build_acceleration_structures(
            std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(),
            std::iter::once(tlas_ref),
        );
        clock.end(encoder, "tlas", instances.len());
""")
s+="""
struct BuildClock(wgpu::QuerySet, wgpu::Buffer, wgpu::Buffer);
impl BuildClock {
    fn start(device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) -> Self {
        let buffer = |usage| device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage, mapped_at_creation: false });
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 });
        let own = Self(set, buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC), buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST));
        encoder.write_timestamp(&own.0, 0);
        own
    }
    fn end(self, encoder: &mut wgpu::CommandEncoder, what: &'static str, count: usize) {
        encoder.write_timestamp(&self.0, 1);
        encoder.resolve_query_set(&self.0, 0..2, &self.1, 0);
        encoder.copy_buffer_to_buffer(&self.1, 0, &self.2, 0, 16);
        let read = self.2.clone();
        encoder.map_buffer_on_submit(&self.2, wgpu::MapMode::Read, .., move |ok| {
            if let (Ok(()), Ok(view)) = (ok, read.get_mapped_range(..)) {
                let at = |i: usize| u64::from_le_bytes(view[i * 8..i * 8 + 8].try_into().unwrap());
                eprintln!("BUILD {what} {} {count}", at(1).saturating_sub(at(0)));
            }
        });
    }
}
"""
open(p,"w",encoding="utf-8",newline="").write(s)
