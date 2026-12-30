//! The Game tab's side of `viewport_screenshot` with `camera: "play"`.
//!
//! The tool (`crate::ai::game_screenshot`) leaves a request in the play state
//! and waits on its reply channel. The game's thread sees it whether the tab
//! is painted or not, has the game draw (a hidden game draws nothing
//! otherwise, so its texture is old) and calls [`serve`]. That thread only
//! submits a copy into a buffer; waiting for the GPU, encoding and writing the
//! file happen on an editor task.
//!
//! No colour conversion: the game draws into an sRGB texture, whose bytes are
//! already encoded as an image file wants them. The tab's `LinearToSrgb`
//! undoes the decode of sampling that texture, which a copy does not do.

use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::WgpuSurfaceHandle;

use super::running::RunningGame;
use super::GameViewport;
use crate::state::build::{McpScreenshotOutcome, ScreenshotFormat};
use crate::state::GameScreenshotRequest;
use crate::state::LevelEditorState;
use crate::ui::viewport::helio_viewport::mcp_screenshot::{encode_jpeg, write_image_file};

/// The largest frame read back (8192 x 8192, 4 bytes a pixel).
const MAX_READBACK_BYTES: u64 = 256 * 1024 * 1024;
/// How long the copy may take on the GPU before the screenshot is given up.
const READBACK_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the task asks whether the copy is done.
const READBACK_POLL: Duration = Duration::from_millis(2);

/// Frames an unseen game draws for a screenshot before the one that is copied:
/// what builds up over frames (temporal history, exposure) starts from nothing
/// or from long ago. About a second and a half of ticks.
const SETTLING_FRAMES: u32 = 90;
/// The size of a game that was never on screen.
const DEFAULT_SIZE: (u32, u32) = (1280, 720);

/// The size and the settling of screenshots of a game nobody sees: its tab is
/// hidden, or the window is minimized and its surface shrunk to a pixel.
#[derive(Debug, Default)]
pub(super) struct UnseenFrames {
    /// The size the tab last had on screen.
    seen: Option<(u32, u32)>,
    /// Frames drawn for the pending screenshot.
    drawn: u32,
}

impl UnseenFrames {
    /// The size to draw this tick in, and whether its frame can be copied for
    /// the pending `screenshot`. `size` is the surface's.
    pub(super) fn plan(
        &mut self,
        painted: bool,
        size: (u32, u32),
        screenshot: bool,
    ) -> ((u32, u32), bool) {
        let has_size = size.0 > 1 && size.1 > 1;
        if has_size {
            self.seen = Some(size);
        }
        if !screenshot || (painted && has_size) {
            self.drawn = 0;
            return (size, true);
        }
        self.drawn += 1;
        let ready = self.drawn > SETTLING_FRAMES;
        (self.seen.unwrap_or(DEFAULT_SIZE), ready)
    }
}

/// Answer the pending screenshot request with the frame the game just drew,
/// or with the reason there is none. While the window is reconfiguring its
/// surface, or the play state is in use, the request stays for the next tick.
pub(super) fn serve(
    surface: &WgpuSurfaceHandle,
    game: &RunningGame,
    shared_state: &Arc<parking_lot::RwLock<LevelEditorState>>,
) {
    // The render thread has not drawn the first frame yet: next tick.
    if !game.has_picture() {
        return;
    }
    let started = Instant::now();
    let copy = match game.out_texture() {
        None => Err("the running game has no picture to copy".to_string()),
        Some(texture) => FrameCopy::submit(surface, &texture),
    };
    let copy = match copy {
        Ok(None) => return,
        Ok(Some(copy)) => Ok(copy),
        Err(error) => Err(error),
    };
    // Gone when the tool timed out in the meantime.
    let request = shared_state
        .try_write()
        .and_then(|mut state| state.play.pie.pending_screenshot.take());
    let Some(request) = request else {
        return;
    };
    answer(surface, copy, request, started);
}

fn answer(
    surface: &WgpuSurfaceHandle,
    copy: Result<FrameCopy, String>,
    request: GameScreenshotRequest,
    started: Instant,
) {
    match copy {
        Ok(copy) => finish_on_task(copy, surface.device().clone(), request, started),
        Err(error) => {
            tracing::warn!("MCP game screenshot failed: {error}");
            let _ = request.reply.send(Err(error));
        }
    }
}

impl GameViewport {
    /// A screenshot asked for while no game runs has nothing to copy.
    pub(super) fn refuse_screenshot(&self) {
        if self
            .shared_state
            .read()
            .play
            .pie
            .pending_screenshot
            .is_none()
        {
            return;
        }
        let request = self.shared_state.write().play.pie.pending_screenshot.take();
        if let Some(request) = request {
            let error = "the game stopped before the screenshot was taken".to_string();
            tracing::warn!("MCP game screenshot failed: {error}");
            let _ = request.reply.send(Err(error));
        }
    }
}

/// Wait for the copy, write the file and answer the tool, off the UI thread.
fn finish_on_task(
    copy: FrameCopy,
    device: wgpu::Device,
    request: GameScreenshotRequest,
    started: Instant,
) {
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Game screenshot (MCP)",
            "Render",
            editor_task_queue::TaskDuration::Short,
        ),
        move |task| {
            task.set_phase("Reading the frame back");
            let result = copy.read(&device).and_then(|image| {
                task.set_phase("Writing the file");
                write(&image, &request, started)
            });
            if let Err(error) = &result {
                tracing::warn!("MCP game screenshot failed: {error}");
            }
            let status = result.as_ref().map(|_| ()).map_err(Clone::clone);
            // The tool may have timed out and gone; nobody to tell then.
            let _ = request.reply.send(result);
            status
        },
    );
}

fn write(
    image: &image::RgbImage,
    request: &GameScreenshotRequest,
    started: Instant,
) -> Result<McpScreenshotOutcome, String> {
    let encoded = match request.format {
        ScreenshotFormat::Png => {
            let mut png = std::io::Cursor::new(Vec::new());
            image
                .write_to(&mut png, image::ImageFormat::Png)
                .map_err(|e| format!("PNG encoding failed: {e}"))?;
            png.into_inner()
        }
        ScreenshotFormat::Jpeg(quality) => encode_jpeg(image, quality)?,
    };
    write_image_file(&request.destination, &encoded)?;
    Ok(McpScreenshotOutcome {
        path: request.destination.clone(),
        width: image.width(),
        height: image.height(),
        format: request.format,
        bytes: encoded.len() as u64,
        tiles: 1,
        millis: started.elapsed().as_millis() as u64,
    })
}

/// How a frame lies in the buffer it is copied to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameLayout {
    width: u32,
    height: u32,
    /// Bytes from one row to the next, padded as a texture copy needs.
    row_stride: u32,
}

impl FrameLayout {
    /// The layout of a frame, or why it cannot be read back. `max_buffer` is
    /// the device's limit.
    fn new(
        (width, height): (u32, u32),
        format: wgpu::TextureFormat,
        max_buffer: u64,
    ) -> Result<Self, String> {
        // What the Game tab asks a game to draw into (`ensure_surface`).
        if format != wgpu::TextureFormat::Rgba8UnormSrgb {
            return Err(format!("the game draws in {format:?}, not Rgba8UnormSrgb"));
        }
        let limit = MAX_READBACK_BYTES.min(max_buffer);
        let row_stride =
            (u64::from(width) * 4).next_multiple_of(u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
        match u32::try_from(row_stride) {
            Ok(row_stride) if u64::from(row_stride) * u64::from(height) <= limit => Ok(Self {
                width,
                height,
                row_stride,
            }),
            _ => Err(format!(
                "the game's frame of {width} x {height} is too big to read back \
                 ({} MiB at most)",
                limit / (1024 * 1024)
            )),
        }
    }

    fn bytes(self) -> u64 {
        u64::from(self.row_stride) * u64::from(self.height)
    }

    /// The picture in `mapped`, without the row padding. Alpha is dropped: the
    /// player sees the game on an opaque tab.
    fn image(self, mapped: &[u8]) -> Result<image::RgbImage, String> {
        let row = self.width as usize * 4;
        let mut rgb = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for line in mapped
            .chunks_exact(self.row_stride as usize)
            .take(self.height as usize)
        {
            for pixel in line[..row].chunks_exact(4) {
                rgb.extend_from_slice(&pixel[..3]);
            }
        }
        image::RgbImage::from_raw(self.width, self.height, rgb)
            .ok_or_else(|| "the frame read back is incomplete".to_string())
    }
}

/// A frame on its way from the GPU.
struct FrameCopy {
    buffer: wgpu::Buffer,
    layout: FrameLayout,
}

impl FrameCopy {
    /// Submit the copy of `texture`; `None` while the window has the queue to
    /// itself.
    fn submit(
        surface: &WgpuSurfaceHandle,
        texture: &wgpu::Texture,
    ) -> Result<Option<Self>, String> {
        if !texture.usage().contains(wgpu::TextureUsages::COPY_SRC) {
            return Err("the running game's picture cannot be copied; build the game again".into());
        }
        let device = surface.device();
        let layout = FrameLayout::new(
            (texture.width(), texture.height()),
            texture.format(),
            device.limits().max_buffer_size,
        )?;
        let Some(_permission) = surface.try_submit_guard() else {
            return Ok(None);
        };
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("game-screenshot-readback"),
            size: layout.bytes(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("game-screenshot-copy"),
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(layout.row_stride),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: layout.width,
                height: layout.height,
                depth_or_array_layers: 1,
            },
        );
        surface.queue().submit([encoder.finish()]);
        Ok(Some(Self { buffer, layout }))
    }

    /// Wait for the copy and take the picture. Blocks, so never on the UI
    /// thread. It asks the device again and again instead of waiting in wgpu,
    /// which would hold a device lock the UI thread's own calls can need.
    fn read(self, device: &wgpu::Device) -> Result<image::RgbImage, String> {
        let slice = self.buffer.slice(..);
        let (mapped, done) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = mapped.send(result);
        });
        let started = Instant::now();
        loop {
            let _ = device.poll(wgpu::PollType::Poll);
            match done.try_recv() {
                Ok(Ok(())) => break,
                Ok(Err(error)) => return Err(format!("GPU readback failed: {error}")),
                Err(TryRecvError::Disconnected) => {
                    return Err("GPU readback was abandoned (is the GPU device lost?)".into())
                }
                Err(TryRecvError::Empty) if started.elapsed() > READBACK_TIMEOUT => {
                    return Err(format!(
                        "the GPU did not finish the copy within {} s",
                        READBACK_TIMEOUT.as_secs()
                    ))
                }
                Err(TryRecvError::Empty) => std::thread::sleep(READBACK_POLL),
            }
        }
        let data = slice
            .get_mapped_range()
            .map_err(|e| format!("could not map the frame: {e}"))?;
        self.layout.image(&data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unseen_game_settles_at_the_size_it_was_last_seen_in() {
        let mut unseen = UnseenFrames::default();
        assert_eq!(unseen.plan(true, (800, 600), true), ((800, 600), true));
        // Minimized: the surface is a pixel, painted or not.
        for _ in 0..SETTLING_FRAMES {
            assert_eq!(unseen.plan(false, (1, 1), true), ((800, 600), false));
        }
        assert_eq!(unseen.plan(true, (1, 1), true), ((800, 600), true));
        // The next request settles again; no request leaves the size alone.
        assert_eq!(unseen.plan(true, (1, 1), false), ((1, 1), true));
        assert_eq!(unseen.plan(false, (1, 1), true), ((800, 600), false));
        // Behind another tab the surface keeps its size.
        let mut never_seen = UnseenFrames::default();
        assert_eq!(
            never_seen.plan(false, (640, 480), true),
            ((640, 480), false)
        );
        assert_eq!(
            UnseenFrames::default().plan(false, (1, 1), true),
            (DEFAULT_SIZE, false)
        );
    }

    const SRGB: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    #[test]
    fn the_picture_has_no_row_padding_and_keeps_the_stored_colours() {
        let layout = FrameLayout::new((2, 2), SRGB, u64::MAX).unwrap();
        assert_eq!(layout.row_stride, 256);
        let mut mapped = vec![0xEE; layout.bytes() as usize];
        mapped[..8].copy_from_slice(&[1, 2, 3, 0, 4, 5, 6, 255]);
        mapped[256..264].copy_from_slice(&[7, 8, 9, 0, 188, 11, 12, 255]);
        let image = layout.image(&mapped).unwrap();
        assert_eq!(image.dimensions(), (2, 2));
        assert_eq!(
            image.as_raw().as_slice(),
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 188, 11, 12]
        );
        assert!(layout.image(&mapped[..256]).is_err(), "a row is missing");
    }

    #[test]
    fn a_frame_over_the_limit_is_refused() {
        assert!(FrameLayout::new((8192, 8192), SRGB, u64::MAX).is_ok());
        for size in [(8192, 8193), (u32::MAX, 1)] {
            let error = FrameLayout::new(size, SRGB, u64::MAX).unwrap_err();
            assert!(error.contains("too big to read back"), "{error}");
        }
        assert!(FrameLayout::new((1920, 1080), SRGB, 1024 * 1024).is_err());
    }

    #[test]
    fn a_format_that_is_not_srgb_bytes_is_refused() {
        let error =
            FrameLayout::new((4, 4), wgpu::TextureFormat::Rgba16Float, u64::MAX).unwrap_err();
        assert!(error.contains("Rgba16Float"), "{error}");
    }
}
