//! Screenshots and project thumbnails, read back from the GPU.
//!
//! Every submit here holds the surface's submit permission, as a viewport's own
//! frame does: a window resize or restore reconfigures the swapchain, which needs
//! the queue idle. It is taken per submit and released before waiting on the GPU,
//! so a long capture does not hold up the window for longer than one frame.

use super::*;
use editor_task_queue::{TaskDescription, TaskDuration};
use std::collections::BTreeMap;
use std::path::Path;

/// Render a high-resolution image as GPU-sized tiles, freezing scene time for
/// the whole sequence and streaming rows to a PNG so output size is not bounded
/// by a single texture or a full-frame CPU allocation.
// Allowed std::fs: the PNG is streamed to a temp file in the OS temp dir, not a
// project file; the `png` encoder streams rows into it as bands finish.
#[expect(clippy::disallowed_methods)]
pub(super) fn capture_viewport_png_tiled(
    engine: &mut GpuRenderer,
    surface: &WgpuSurfaceHandle,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    out_path: &std::path::Path,
    mut on_tile_complete: impl FnMut(u64, u64),
) -> Result<(), String> {
    let device = surface.device();
    if width == 0 || height == 0 {
        return Err("Screenshot dimensions must be non-zero".into());
    }
    let max_dimension = device.limits().max_texture_dimension_2d;
    let tile_side = 8192u32.min(max_dimension).max(1);
    // Bound assembled CPU memory while preserving reasonably sized GPU jobs.
    const BAND_BYTES: u64 = 512 * 1024 * 1024;
    let band_height = (BAND_BYTES / (u64::from(width) * 4))
        .max(1)
        .min(u64::from(tile_side)) as u32;
    let columns = width.div_ceil(tile_side);
    let rows = height.div_ceil(band_height);
    let total_tiles = u64::from(columns) * u64::from(rows);
    let mut completed_tiles = 0;

    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out_path)
        .map_err(|e| format!("Could not create temporary PNG: {e}"))?;
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let writer = encoder
        .write_header()
        .map_err(|e| format!("Could not start PNG encoding: {e}"))?;
    let mut writer = writer
        .into_stream_writer()
        .map_err(|e| format!("Could not stream PNG data: {e}"))?;

    let mut band_y = 0;
    while band_y < height {
        let tile_height = band_height.min(height - band_y);
        let mut tiles = Vec::new();
        let mut tile_x = 0;
        while tile_x < width {
            let tile_width = tile_side.min(width - tile_x);
            let pixels = capture_viewport_tile(
                engine,
                surface,
                format,
                [width, height],
                [tile_x, band_y],
                [tile_width, tile_height],
            )
            .map_err(|error| {
                format!(
                    "Screenshot tile at ({tile_x}, {band_y}) with size {tile_width} × {tile_height} failed: {error}"
                )
            })?;
            tiles.push((tile_width, pixels));
            completed_tiles += 1;
            on_tile_complete(completed_tiles, total_tiles);
            tile_x += tile_width;
        }

        let mut row = Vec::with_capacity(width as usize * 4);
        for y in 0..tile_height as usize {
            row.clear();
            for (tile_width, pixels) in &tiles {
                let row_bytes = *tile_width as usize * 4;
                let start = y * row_bytes;
                row.extend_from_slice(&pixels[start..start + row_bytes]);
            }
            std::io::Write::write_all(&mut writer, &row)
                .map_err(|e| format!("Could not write PNG rows: {e}"))?;
        }
        band_y += tile_height;
    }
    writer
        .finish()
        .map_err(|e| format!("Could not finish PNG file: {e}"))
}

fn capture_viewport_tile(
    engine: &mut GpuRenderer,
    surface: &WgpuSurfaceHandle,
    format: wgpu::TextureFormat,
    full_size: [u32; 2],
    origin: [u32; 2],
    tile_size: [u32; 2],
) -> Result<Vec<u8>, String> {
    let [width, height] = tile_size;
    let device = surface.device();
    let queue = surface.queue();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("high-res-screenshot-tile"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let crop = engine_backend::subsystems::render::FrameCrop {
        full_size,
        origin,
        tile_size,
    };
    // A still camera converges: the references average the frames a still view draws, and a capture
    // is one still view. Frames drawn before the kept one give the temporal resolve its history
    // (scene time is frozen, so they are the same picture drawn again with fresh stochastic draws).
    // At most `SETTLING_FRAMES_IN_FLIGHT` of them are on the GPU at once, as for a viewport's own frames
    // (`render_runtimes::in_flight`). Submitted back to back they all were (90 for the temporal resolve):
    // each holds its command encoders until the GPU finishes it, so one capture put about a thousand
    // encoders in flight, and wgpu keeps every encoder it made, with the driver's command memory (about
    // 10 GB of system RAM measured, `docs/public/docs/engine-dev/memory/process-memory.md`). Waiting costs nothing: the GPU is the
    // bottleneck of a capture either way.
    const SETTLING_FRAMES_IN_FLIGHT: usize = 2;
    let mut in_flight = std::collections::VecDeque::with_capacity(SETTLING_FRAMES_IN_FLIGHT + 1);
    for _ in 0..engine.capture_settling_frames() {
        let submission = {
            let _permission = surface.submit_guard();
            engine.render_capture_tile(device, queue, &view, width, height, format, crop)
        }
        .ok_or_else(|| "Helio did not submit a screenshot warm-up frame".to_string())?;
        in_flight.push_back(submission);
        if in_flight.len() > SETTLING_FRAMES_IN_FLIGHT {
            let oldest = in_flight.pop_front();
            let _ = device.poll(wgpu::PollType::Wait {
                submission_index: oldest,
                timeout: None,
            });
        }
    }
    {
        let _permission = surface.submit_guard();
        engine.render_capture_tile(device, queue, &view, width, height, format, crop)
    }
    .ok_or_else(|| "Helio did not submit the screenshot tile".to_string())?;

    let bytes_per_row = align_up(width.checked_mul(4).ok_or("Tile row is too wide")?, 256);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("high-res-screenshot-tile-readback"),
        size: u64::from(bytes_per_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("high-res-screenshot-tile-copy"),
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    {
        let _permission = surface.submit_guard();
        queue.submit([encoder.finish()]);
    }
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    match rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(format!("GPU tile readback failed: {error}")),
        Err(error) => return Err(format!("GPU tile readback callback failed: {error}")),
    }
    let data = slice
        .get_mapped_range()
        .map_err(|e| format!("Could not map screenshot tile: {e}"))?;
    let row_bytes = width as usize * 4;
    let mut pixels = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height {
        let start = row as usize * bytes_per_row as usize;
        pixels.extend_from_slice(&data[start..start + row_bytes]);
    }
    drop(data);
    staging.unmap();
    Ok(pixels)
}

/// Renders the current Helio scene into an offscreen texture, reads it back
/// from the GPU, and has it written to `out_path` as a PNG (in a task,
/// [`save_thumbnail`]). Used to capture project thumbnails on scene save.
pub(super) fn capture_viewport_thumbnail(
    engine: &mut GpuRenderer,
    surface: &WgpuSurfaceHandle,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    out_path: &std::path::Path,
) {
    let device = surface.device();
    let queue = surface.queue();

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("thumbnail-capture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    {
        let _permission = surface.submit_guard();
        let _ = engine.render_frame_to_surface(device, queue, &view, width, height, format);
    }

    let bytes_per_row = align_up(width * 4, 256);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("thumbnail-staging"),
        size: (bytes_per_row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("thumbnail-readback"),
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    {
        let _permission = surface.submit_guard();
        queue.submit([encoder.finish()]);
    }

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    match rx.recv() {
        Ok(Ok(())) => {}
        _ => {
            tracing::warn!("[THUMBNAIL] Failed to map readback buffer");
            return;
        }
    }

    let data = match slice.get_mapped_range() {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("[THUMBNAIL] Failed to get mapped range: {:?}", e);
            return;
        }
    };
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let start = (row * bytes_per_row) as usize;
        let end = start + (width * 4) as usize;
        pixels.extend_from_slice(&data[start..end]);
    }
    drop(data);
    staging.unmap();

    save_thumbnail(
        out_path.to_path_buf(),
        Thumbnail {
            width,
            height,
            pixels,
        },
    );
}

/// A thumbnail read back from the GPU, not yet on disk.
struct Thumbnail {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// Thumbnails waiting for the disk. One writer at a time takes them, so a later
/// save of a file always lands after an earlier one, and one still waiting is
/// replaced by the next.
struct ThumbnailQueue {
    state: parking_lot::Mutex<QueueState>,
}

struct QueueState {
    waiting: BTreeMap<PathBuf, Thumbnail>,
    writing: bool,
}

/// The right to write what waits in a queue. Dropped without finishing (its
/// task cancelled, or a panic), it frees the queue for the next writer.
struct WriterTurn<'a>(&'a ThumbnailQueue);

impl ThumbnailQueue {
    const fn new() -> Self {
        Self {
            state: parking_lot::Mutex::new(QueueState {
                waiting: BTreeMap::new(),
                writing: false,
            }),
        }
    }

    /// Queue a thumbnail. A turn is returned when no writer has it: the caller
    /// must then run one.
    fn push(&self, path: PathBuf, thumbnail: Thumbnail) -> Option<WriterTurn<'_>> {
        let mut state = self.state.lock();
        state.waiting.insert(path, thumbnail);
        if std::mem::replace(&mut state.writing, true) {
            return None;
        }
        Some(WriterTurn(self))
    }
}

impl WriterTurn<'_> {
    fn run(self, mut write: impl FnMut(&Path, Thumbnail)) {
        let queue = self.0;
        loop {
            let mut state = queue.state.lock();
            let Some((path, thumbnail)) = state.waiting.pop_first() else {
                state.writing = false;
                // Freed here, under the lock: dropping the turn later would
                // free it again, under a writer that may have started since.
                std::mem::forget(self);
                return;
            };
            drop(state);
            write(&path, thumbnail);
        }
    }
}

impl Drop for WriterTurn<'_> {
    fn drop(&mut self) {
        self.0.state.lock().writing = false;
    }
}

static THUMBNAILS: ThumbnailQueue = ThumbnailQueue::new();

/// Encode and write `thumbnail` in a task. Nothing waits for it when the editor
/// closes: the file is replaced whole, so an abandoned write leaves the
/// previous thumbnail.
fn save_thumbnail(path: PathBuf, thumbnail: Thumbnail) {
    if let Some(turn) = THUMBNAILS.push(path, thumbnail) {
        editor_task_queue::global().submit(
            TaskDescription::new("Save level thumbnail", "level", TaskDuration::Short),
            move |_| {
                turn.run(write_thumbnail);
                Ok::<(), String>(())
            },
        );
    }
}

fn write_thumbnail(path: &Path, thumbnail: Thumbnail) {
    let Thumbnail {
        width,
        height,
        pixels,
    } = thumbnail;
    let Some(rgba) = image::RgbaImage::from_raw(width, height, pixels) else {
        tracing::warn!(
            "[THUMBNAIL] Pixel buffer size mismatch for {}x{}",
            width,
            height
        );
        return;
    };

    // Encode in memory; the VFS write creates the parent folders.
    let mut png = std::io::Cursor::new(Vec::new());
    let saved = rgba
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())
        .and_then(|()| {
            // A remote project's provider has no atomic replace.
            if engine_fs::virtual_fs::is_remote() || engine_fs::is_cloud_path(path) {
                engine_fs::virtual_fs::write_file(path, png.get_ref())
            } else {
                engine_fs::virtual_fs::write_file_atomically(path, png.get_ref())
            }
            .map_err(|e| e.to_string())
        });
    match saved {
        Ok(()) => tracing::info!("[THUMBNAIL] Saved viewport thumbnail to {}", path.display()),
        Err(e) => tracing::warn!("[THUMBNAIL] Failed to save {}: {}", path.display(), e),
    }
}

fn align_up(n: u32, align: u32) -> u32 {
    (n + align - 1) & !(align - 1)
}

#[cfg(test)]
mod tests {
    use super::{save_thumbnail, write_thumbnail, Thumbnail, ThumbnailQueue};
    use editor_task_queue::{blocking_snapshots, register_current_thread, ThreadRole, ThreadSpec};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn thumbnail(shade: u8) -> Thumbnail {
        Thumbnail {
            width: 2,
            height: 2,
            pixels: vec![shade; 16],
        }
    }

    #[test]
    fn a_later_save_wins_and_one_writer_runs_at_a_time() {
        let queue = ThumbnailQueue::new();
        let path = PathBuf::from("thumbnail.png");
        let turn = queue
            .push(path.clone(), thumbnail(1))
            .expect("first writer");
        assert!(queue.push(path.clone(), thumbnail(2)).is_none());
        let mut written = Vec::new();
        turn.run(|_, image| {
            // Saved again while this one is written: the same writer takes it.
            if image.pixels[0] == 2 {
                assert!(queue.push(path.clone(), thumbnail(3)).is_none());
                assert!(queue.push(path.clone(), thumbnail(4)).is_none());
            }
            written.push(image.pixels[0]);
        });
        assert_eq!(written, [2, 4]);

        // A writer that never ran does not block the next one.
        drop(queue.push(path.clone(), thumbnail(5)));
        assert!(queue.push(path, thumbnail(6)).is_some());
    }

    #[test]
    fn a_thumbnail_is_written_off_the_ui_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".pulsar").join("thumbnail.png");
        // An older thumbnail is replaced.
        write_thumbnail(&path, thumbnail(9));
        let ui_path = path.clone();
        std::thread::spawn(move || {
            let _ui = register_current_thread(ThreadSpec::new("test-ui", ThreadRole::Main));
            save_thumbnail(ui_path, thumbnail(200));
            assert!(!blocking_snapshots()
                .iter()
                .any(|site| site.location.file().ends_with("thumbnail.rs")));
        })
        .join()
        .unwrap();

        let started = Instant::now();
        while image::open(&path).map_or(true, |image| image.to_rgba8().as_raw()[0] != 200) {
            assert!(started.elapsed() < Duration::from_secs(10), "never written");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
