//! Persistent GPU objects for Pulsar's own render work.
//!
//! Every frame a viewport renders may upload, read back and bind; none of
//! that may create GPU objects in steady state. Each created wgpu object is
//! a driver object (a Vulkan buffer, a descriptor set, a D3D12 heap range)
//! that the driver tracks until the GPU is done with it, so objects made and
//! dropped every frame grow driver memory and cost CPU in submit and poll.
//!
//! - [`BindGroupCache`]: a bind group kept while the resources it binds are
//!   the same ones; rebuilt only when one of them is replaced. Not for a scene
//!   buffer: it would keep a grown pool's old one while its owner is idle
//!   (`helio_core::gpu_cache::BindGroupSlot` lets go of it).
//! - [`ReadbackRing`]: GPU-to-CPU copies through a ring of reused
//!   `MAP_READ` buffers, mapped asynchronously; the frame never waits.
//! - [`TextureReadback`]: a picture's pixels on the CPU, through one reused
//!   buffer; the frame never waits.
//! - [`Uploads`]: a staging pool for CPU-to-GPU writes, recorded into an
//!   encoder from reused `MAP_WRITE` chunks ([`wgpu::util::StagingBelt`])
//!   instead of `Queue::write_buffer`, which makes a new staging buffer for
//!   every call. One pool serves every writer into the same encoder (a
//!   renderer's scene derivations share theirs).
//!
//! The cache and the ring count what they create (`created`), so tests can
//! show that a steady frame creates nothing.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// A bind group kept while the resources it binds are the same ones.
///
/// `K` names those resources (wgpu objects compare by identity): the cache
/// holds the key, so a replaced resource is not freed, and its id not
/// reused, while the cache still compares against it. Whatever else the
/// bind group needs (a texture view of a keyed texture) is kept with it.
pub struct BindGroupCache<K, Extra = ()> {
    built: Option<(K, wgpu::BindGroup, Extra)>,
    created: u64,
}

impl<K, Extra> Default for BindGroupCache<K, Extra> {
    fn default() -> Self {
        Self {
            built: None,
            created: 0,
        }
    }
}

impl<K: PartialEq, Extra> BindGroupCache<K, Extra> {
    /// The bind group for `key`, built by `build` only when `key` differs
    /// from the last one.
    pub fn get_or_build(
        &mut self,
        key: K,
        build: impl FnOnce(&K) -> (wgpu::BindGroup, Extra),
    ) -> &wgpu::BindGroup {
        if self
            .built
            .as_ref()
            .is_none_or(|(built, _, _)| *built != key)
        {
            let (group, extra) = build(&key);
            self.built = Some((key, group, extra));
            self.created += 1;
        }
        &self.built.as_ref().expect("bind group built above").1
    }

    /// Bind groups built so far.
    pub fn created(&self) -> u64 {
        self.created
    }
}

const FREE: u8 = 0;
const RECORDED: u8 = 1;
const MAPPING: u8 = 2;
const READY: u8 = 3;
const FAILED: u8 = 4;

struct ReadbackSlot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    len: u64,
    sequence: u64,
}

/// GPU-to-CPU readbacks through `depth` reused `MAP_READ` buffers.
///
/// [`copy`](Self::copy) records a copy into a free slot (or reports that
/// every slot is still in flight), [`after_submit`](Self::after_submit)
/// starts mapping what was recorded, and [`read_latest`](Self::read_latest)
/// hands over the newest finished copy and recycles its slot. Nothing
/// blocks: a slot is read only once its map callback has fired, which the
/// renderer's own device polls drive. A slot's buffer is replaced only when
/// a copy outgrows it (to the next power of two).
pub struct ReadbackRing {
    label: &'static str,
    depth: usize,
    slots: Vec<ReadbackSlot>,
    next_sequence: u64,
    /// The newest sequence handed out: older copies that finish later are
    /// stale and are recycled unread.
    read_sequence: u64,
    created: u64,
}

impl ReadbackRing {
    pub fn new(label: &'static str, depth: usize) -> Self {
        Self {
            label,
            depth: depth.max(1),
            slots: Vec::new(),
            next_sequence: 1,
            read_sequence: 0,
            created: 0,
        }
    }

    /// Whether [`copy`](Self::copy) would find a slot (a caller that stages its
    /// source first asks, so a full ring costs it nothing).
    pub fn has_free_slot(&self) -> bool {
        self.slots.len() < self.depth
            || self
                .slots
                .iter()
                .any(|slot| slot.state.load(Ordering::Acquire) == FREE)
    }

    /// Record a copy of `source[..len]` into a free slot. False (nothing
    /// recorded) while every slot is still in flight.
    pub fn copy(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Buffer,
        len: u64,
    ) -> bool {
        self.copy_range(device, encoder, source, 0, len)
    }

    /// [`Self::copy`] of `source[offset..offset + len]` (both multiples of 4 bytes).
    pub fn copy_range(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Buffer,
        offset: u64,
        len: u64,
    ) -> bool {
        let len = len.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let free = self
            .slots
            .iter()
            .position(|slot| slot.state.load(Ordering::Acquire) == FREE);
        let index = match free {
            Some(index) => index,
            None if self.slots.len() < self.depth => {
                let buffer = self.make_buffer(device, len);
                self.slots.push(ReadbackSlot {
                    buffer,
                    state: Arc::new(AtomicU8::new(FREE)),
                    len: 0,
                    sequence: 0,
                });
                self.slots.len() - 1
            }
            None => return false,
        };
        if self.slots[index].buffer.size() < len {
            let buffer = self.make_buffer(device, len);
            self.slots[index].buffer = buffer;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        let slot = &mut self.slots[index];
        encoder.copy_buffer_to_buffer(source, offset, &slot.buffer, 0, len);
        slot.len = len;
        slot.sequence = sequence;
        slot.state.store(RECORDED, Ordering::Release);
        true
    }

    fn make_buffer(&mut self, device: &wgpu::Device, len: u64) -> wgpu::Buffer {
        self.created += 1;
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(self.label),
            size: len.max(wgpu::COPY_BUFFER_ALIGNMENT).next_power_of_two(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Start mapping the copies recorded since the last call. Call once the
    /// encoder that recorded them has been submitted.
    pub fn after_submit(&mut self) {
        for slot in &self.slots {
            if slot.state.load(Ordering::Acquire) != RECORDED {
                continue;
            }
            slot.state.store(MAPPING, Ordering::Release);
            let state = slot.state.clone();
            slot.buffer
                .slice(..slot.len)
                .map_async(wgpu::MapMode::Read, move |result| {
                    state.store(
                        if result.is_ok() { READY } else { FAILED },
                        Ordering::Release,
                    );
                });
        }
    }

    /// The newest finished copy, handed to `read`; its slot (and any older
    /// finished one) is recycled. `None` while none has finished.
    pub fn read_latest<R>(&mut self, read: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let mut newest: Option<usize> = None;
        for (index, slot) in self.slots.iter().enumerate() {
            match slot.state.load(Ordering::Acquire) {
                READY if slot.sequence > self.read_sequence => {
                    if newest.is_none_or(|n| self.slots[n].sequence < slot.sequence) {
                        newest = Some(index);
                    }
                }
                READY => {
                    slot.buffer.unmap();
                    slot.state.store(FREE, Ordering::Release);
                }
                FAILED => {
                    tracing::warn!("{}: readback map failed", self.label);
                    slot.state.store(FREE, Ordering::Release);
                }
                _ => {}
            }
        }
        let index = newest?;
        // Older finished copies are stale once a newer one is read.
        self.read_sequence = self.slots[index].sequence;
        for slot in &self.slots {
            if slot.sequence < self.read_sequence && slot.state.load(Ordering::Acquire) == READY {
                slot.buffer.unmap();
                slot.state.store(FREE, Ordering::Release);
            }
        }
        let slot = &self.slots[index];
        let result = {
            let view = slot
                .buffer
                .slice(..slot.len)
                .get_mapped_range()
                .expect("a ready readback slot is mapped");
            read(&view)
        };
        slot.buffer.unmap();
        slot.state.store(FREE, Ordering::Release);
        Some(result)
    }

    /// Buffers created so far (one per slot, plus one per outgrown copy).
    pub fn created(&self) -> u64 {
        self.created
    }
}

/// Where a [`TextureReadback`]'s copy stands.
#[derive(Default)]
pub enum TextureCopy {
    /// Nothing was copied, or the last copy was taken.
    #[default]
    Empty,
    /// The GPU has not finished it.
    Pending,
    /// The pixels, 4 bytes each, in tightly packed rows.
    Ready(Vec<u8>),
    /// The device refused to map it (it is lost).
    Failed,
}

/// The pixels of a texture of 4-byte texels, copied to the CPU without
/// waiting for the GPU: [`copy`](Self::copy) submits, [`take`](Self::take)
/// hands the pixels over once the map callback has fired, which any poll of
/// the device drives. One picture at a time, through one reused buffer.
pub struct TextureReadback {
    buffer: wgpu::Buffer,
    size: (u32, u32),
    /// Bytes a texel.
    texel: u32,
    padded_row: u32,
    state: Arc<Mutex<TextureCopy>>,
}

impl TextureReadback {
    /// For pictures of `size` with 4 bytes a texel.
    pub fn new(device: &wgpu::Device, label: &str, size: (u32, u32)) -> Self {
        Self::with_texel_bytes(device, label, size, 4)
    }

    /// For pictures of `size` with `texel` bytes a texel.
    pub fn with_texel_bytes(
        device: &wgpu::Device,
        label: &str,
        size: (u32, u32),
        texel: u32,
    ) -> Self {
        let padded_row = (size.0 * texel).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: u64::from(padded_row) * u64::from(size.1),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            size,
            texel,
            padded_row,
            state: Arc::default(),
        }
    }

    /// The pictures' size.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Whether the last copy is still on the GPU; the next one must wait.
    pub fn is_pending(&self) -> bool {
        matches!(*self.lock(), TextureCopy::Pending)
    }

    /// Submit a copy of `texture` (this readback's size, `COPY_SRC`). Not
    /// while one [`is_pending`](Self::is_pending).
    pub fn copy(&self, device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) {
        let (width, height) = self.size;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Texture readback"),
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        *self.lock() = TextureCopy::Pending;
        let state = Arc::clone(&self.state);
        let buffer = self.buffer.clone();
        let (padded_row, row) = (
            self.padded_row as usize,
            width as usize * self.texel as usize,
        );
        self.buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let pixels = result.ok().and_then(|()| {
                    let pixels = buffer.slice(..).get_mapped_range().ok().map(|mapped| {
                        let mut pixels = Vec::with_capacity(row * height as usize);
                        for line in mapped.chunks(padded_row) {
                            pixels.extend_from_slice(&line[..row]);
                        }
                        pixels
                    });
                    buffer.unmap();
                    pixels
                });
                *state.lock().unwrap_or_else(|e| e.into_inner()) =
                    pixels.map_or(TextureCopy::Failed, TextureCopy::Ready);
            });
    }

    /// Where the copy stands; a finished or failed one is handed over and
    /// forgotten.
    pub fn take(&self) -> TextureCopy {
        let mut state = self.lock();
        match *state {
            TextureCopy::Pending => TextureCopy::Pending,
            _ => std::mem::take(&mut *state),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TextureCopy> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A staging pool for CPU-to-GPU writes into one encoder at a time (clones
/// share it).
///
/// A write is recorded into the caller's encoder from a reused `MAP_WRITE`
/// chunk; [`finish`](Self::finish) before that encoder is submitted,
/// [`recall`](Self::recall) after, and the chunks come back for reuse once
/// the GPU has copied from them. Chunks are created only while the writes
/// in flight outgrow the ones the pool already has.
///
/// Writers that share a pool must write into the same encoder (as a
/// renderer's scene derivations do): `finish` closes every chunk written so
/// far, and a chunk recalled while another encoder still copies from it
/// would be mapped under that encoder.
#[derive(Clone)]
pub struct Uploads {
    belt: Arc<Mutex<wgpu::util::StagingBelt>>,
}

/// Bytes in one staging chunk: one chunk holds a frame's small writes.
const UPLOAD_CHUNK_BYTES: u64 = 256 * 1024;

impl Uploads {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            belt: Arc::new(Mutex::new(wgpu::util::StagingBelt::new(
                device.clone(),
                UPLOAD_CHUNK_BYTES,
            ))),
        }
    }

    /// Record a write of `data` to `target` at `offset` (both multiples of
    /// 4 bytes; empty data writes nothing).
    pub fn write(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Buffer,
        offset: u64,
        data: &[u8],
    ) {
        let Some(size) = wgpu::BufferSize::new(data.len() as u64) else {
            return;
        };
        let mut belt = self.belt.lock().expect("upload belt poisoned");
        belt.write_buffer(encoder, target, offset, size)
            .copy_from_slice(data);
    }

    /// Close the chunks written so far; call before submitting the encoder
    /// the writes went into.
    pub fn finish(&self) {
        self.belt.lock().expect("upload belt poisoned").finish();
    }

    /// Take back the closed chunks once the GPU is done with them; call
    /// after submitting.
    pub fn recall(&self) {
        self.belt.lock().expect("upload belt poisoned").recall();
    }
}

#[cfg(all(test, feature = "render"))]
mod tests {
    use super::*;

    /// `None` on a machine with no adapter: the test returns ([`gpu_test`]).
    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = gpu_test::adapter_or_skip(pollster::block_on(
            instance.request_adapter(&Default::default()),
        ))?;
        Some(pollster::block_on(adapter.request_device(&Default::default())).expect("a GPU device"))
    }

    fn storage(device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu objects test"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Frames of writes and readbacks through the pool and the ring read
    /// every value back they
    /// copy, newest first, from the ring's first buffers. A frame the GPU has
    /// not caught up with may find every slot in flight and copy nothing.
    #[test]
    fn readbacks_and_uploads_reuse_their_buffers() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let source = storage(&device, 16);
        let uploads = Uploads::new(&device);
        let mut ring = ReadbackRing::new("gpu objects test readback", 3);
        let mut read = Vec::new();
        let mut newest_copied = None;
        for frame in 0..60u32 {
            let mut encoder = device.create_command_encoder(&Default::default());
            uploads.write(&mut encoder, &source, 0, bytemuck::cast_slice(&[frame; 4]));
            if ring.copy(&device, &mut encoder, &source, 16) {
                newest_copied = Some(frame);
            }
            uploads.finish();
            queue.submit([encoder.finish()]);
            uploads.recall();
            ring.after_submit();
            let _ = device.poll(wgpu::PollType::Poll);
            if let Some(value) = ring.read_latest(|bytes| bytemuck::cast_slice::<u8, u32>(bytes)[0])
            {
                read.push(value);
            }
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        read.extend(ring.read_latest(|bytes| bytemuck::cast_slice::<u8, u32>(bytes)[0]));
        assert_eq!(
            read.last(),
            newest_copied.as_ref(),
            "the newest frame copied: {read:?}"
        );
        // Drained, every slot is free again: the next frame reads back.
        let mut encoder = device.create_command_encoder(&Default::default());
        uploads.write(&mut encoder, &source, 0, bytemuck::cast_slice(&[60u32; 4]));
        assert!(ring.copy(&device, &mut encoder, &source, 16));
        uploads.finish();
        queue.submit([encoder.finish()]);
        uploads.recall();
        ring.after_submit();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(
            ring.read_latest(|bytes| bytemuck::cast_slice::<u8, u32>(bytes)[0]),
            Some(60)
        );
        assert!(
            read.windows(2).all(|w| w[0] < w[1]),
            "newest first, never stale: {read:?}"
        );
        assert!(ring.created() <= 3, "{} readback buffers", ring.created());
    }

    /// While every slot is in flight a copy records nothing, rather than
    /// overwriting one or making another buffer.
    #[test]
    fn a_full_ring_refuses_further_copies() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let source = storage(&device, 16);
        let mut ring = ReadbackRing::new("gpu objects test readback", 3);
        let mut encoder = device.create_command_encoder(&Default::default());
        for _ in 0..3 {
            assert!(ring.copy(&device, &mut encoder, &source, 16));
        }
        assert!(!ring.copy(&device, &mut encoder, &source, 16));
        queue.submit([encoder.finish()]);
        ring.after_submit();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(ring.read_latest(|_| ()).is_some());
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(ring.copy(&device, &mut encoder, &source, 16));
        assert_eq!(ring.created(), 3);
    }

    /// A picture whose rows are not a multiple of the copy alignment comes
    /// back in tightly packed rows, and one readback serves many pictures.
    #[test]
    fn a_textures_pixels_come_back_in_packed_rows() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let size = (3, 2);
        let extent = wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let readback = TextureReadback::new(&device, "gpu objects test readback", size);
        assert!(matches!(readback.take(), TextureCopy::Empty));
        for picture in 0..3u8 {
            let pixels: Vec<u8> = (0..24).map(|i| i + picture).collect();
            queue.write_texture(
                texture.as_image_copy(),
                &pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(12),
                    rows_per_image: None,
                },
                extent,
            );
            readback.copy(&device, &queue, &texture);
            assert!(readback.is_pending());
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let TextureCopy::Ready(read) = readback.take() else {
                panic!("the copy finished");
            };
            assert_eq!(read, pixels);
            assert!(matches!(readback.take(), TextureCopy::Empty));
        }
    }

    /// Every error the device reports from here on, rather than a panic in
    /// whichever call ran its callback.
    fn errors(device: &wgpu::Device) -> Arc<Mutex<Vec<String>>> {
        let errors = Arc::<Mutex<Vec<String>>>::default();
        let seen = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error| {
            seen.lock().unwrap().push(error.to_string());
        }));
        errors
    }

    /// Bytes the device's allocator holds, where the backend reports it.
    fn allocated(device: &wgpu::Device) -> Option<u64> {
        device
            .generate_allocator_report()
            .map(|report| report.total_allocated_bytes)
    }

    /// Dropping a ring cancels its readbacks, mapping or only recorded: their
    /// callbacks run without an error and its buffers are freed.
    #[test]
    fn a_dropped_ring_frees_the_buffers_of_cancelled_readbacks() {
        const BYTES: u64 = 4 * 1024 * 1024;
        let Some((device, queue)) = gpu() else {
            return;
        };
        let errors = errors(&device);
        let source = storage(&device, BYTES);
        queue.submit([]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let before = allocated(&device);
        for _ in 0..8 {
            let mut ring = ReadbackRing::new("gpu objects test readback", 3);
            let mut encoder = device.create_command_encoder(&Default::default());
            assert!(ring.copy(&device, &mut encoder, &source, BYTES));
            queue.submit([encoder.finish()]);
            ring.after_submit(); // mapping
            let mut encoder = device.create_command_encoder(&Default::default());
            assert!(ring.copy(&device, &mut encoder, &source, BYTES));
            queue.submit([encoder.finish()]); // recorded, never mapped
            drop(ring);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        if let (Some(before), Some(after)) = (before, allocated(&device)) {
            assert!(
                after < before + BYTES,
                "cancelled readbacks kept their buffers: {before} then {after}"
            );
        }
        assert!(errors.lock().unwrap().is_empty(), "{errors:?}");
    }

    /// A readback that does not complete keeps its slot: the ring hands over
    /// nothing and refuses further copies rather than growing, and takes
    /// copies again once the device has been polled.
    #[test]
    fn readbacks_that_have_not_completed_hold_their_slots() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let errors = errors(&device);
        let source = storage(&device, 16);
        let mut ring = ReadbackRing::new("gpu objects test readback", 2);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(ring.copy(&device, &mut encoder, &source, 16));
        assert!(ring.copy(&device, &mut encoder, &source, 16));
        // Not yet submitted or mapped, as with an abandoned frame.
        for _ in 0..4 {
            let _ = device.poll(wgpu::PollType::Poll);
            assert!(ring.read_latest(|_| ()).is_none());
            assert!(!ring.has_free_slot());
        }
        queue.submit([encoder.finish()]);
        ring.after_submit();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(ring.read_latest(|_| ()).is_some());
        assert!(ring.has_free_slot());
        assert_eq!(ring.created(), 2);
        assert!(errors.lock().unwrap().is_empty(), "{errors:?}");
    }

    /// Dropping a texture readback while its copy is on the GPU cancels it
    /// without an error.
    #[test]
    fn a_dropped_texture_readback_cancels_cleanly() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let errors = errors(&device);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 512,
                height: 512,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.submit([]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let before = allocated(&device);
        for _ in 0..8 {
            let readback = TextureReadback::new(&device, "gpu objects test readback", (512, 512));
            readback.copy(&device, &queue, &texture);
            drop(readback);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        if let (Some(before), Some(after)) = (before, allocated(&device)) {
            assert!(
                after < before + 512 * 512 * 4,
                "cancelled readbacks kept their buffers: {before} then {after}"
            );
        }
        assert!(errors.lock().unwrap().is_empty(), "{errors:?}");
    }
}
