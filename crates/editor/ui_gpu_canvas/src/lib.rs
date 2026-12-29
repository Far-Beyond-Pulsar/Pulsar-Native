//! A canvas drawn by its own shader into a GPU surface the window shows:
//! boxes, text, lines, triangles, diamonds and pictures, one instanced draw.
//!
//! A view that only pans or zooms calls [`GpuCanvas::draw`] and then
//! `Window::refresh_buffers`, which shows the window's last UI again with the
//! new surface: no layout and no element paint.

mod atlas;
mod images;
mod list;
mod renderer;

pub use images::CELL as MAX_IMAGE_SIZE;
pub use list::DrawList;

use atlas::TextCache;
use gpui::{Bounds, Hsla, Pixels, WgpuSurfaceHandle, Window};
use images::ImageCache;
use list::Instance;
use renderer::Renderer;
use ui::PixelsExt as _;

/// The canvas's one text size, in pixels.
pub const TEXT_SIZE: f32 = 11.0;

#[derive(Default)]
pub struct GpuCanvas {
    renderer: Option<Renderer>,
    text: TextCache,
    images: ImageCache,
    shapes: Vec<Instance>,
    /// Where the window last put it.
    bounds: Option<Bounds<Pixels>>,
}

impl GpuCanvas {
    /// The surface to show, made on the window's device and made anew after
    /// that device is lost.
    pub fn surface(&mut self, window: &mut Window) -> Option<WgpuSurfaceHandle> {
        if self
            .renderer
            .as_ref()
            .is_some_and(|r| r.surface().is_device_lost())
        {
            self.renderer = None;
        }
        if self.renderer.is_none() {
            let scale = window.scale_factor();
            let (width, height) = self.bounds.map_or((1280.0, 640.0), |b| {
                (b.size.width.as_f32(), b.size.height.as_f32())
            });
            // The window composites these bytes as they are, as it draws the
            // rest of the UI: no sRGB encoding.
            let surface = window
                .create_wgpu_surface(
                    (width * scale).round().max(1.0) as u32,
                    (height * scale).round().max(1.0) as u32,
                    wgpu::TextureFormat::Bgra8Unorm,
                )
                // Until the window has a new device, a new surface is on the
                // lost one too.
                .filter(|s| !s.is_device_lost())?;
            self.renderer = Some(Renderer::new(surface));
            // The textures are new.
            self.text.forget_glyphs();
            self.images.clear();
        }
        self.renderer.as_ref().map(|r| r.surface().clone())
    }

    /// Take what only a paint of the window knows.
    pub fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.bounds = Some(bounds);
        self.text
            .prepare(window.text_style().font(), window.scale_factor());
    }

    /// Draw what `paint` puts in the list, in window coordinates, over
    /// `background`. The flag is false when what shows is not final (no
    /// surface yet, or not the canvas's size): draw again.
    pub fn draw<R: Default>(
        &mut self,
        window: &Window,
        background: Hsla,
        mut paint: impl FnMut(&mut DrawList, Bounds<Pixels>) -> R,
    ) -> (R, bool) {
        let (Some(bounds), Some(renderer)) = (self.bounds, self.renderer.as_mut()) else {
            return (R::default(), false);
        };
        let scale = window.scale_factor();
        let mut attempts = 0;
        let result = loop {
            self.images.begin_frame();
            let mut list = DrawList::new(
                window,
                &mut self.text,
                &mut self.images,
                &mut self.shapes,
                bounds,
                scale,
            );
            let result = paint(&mut list, bounds);
            attempts += 1;
            // A full glyph texture starts over, with only what this view needs.
            if !self.text.full || attempts > 1 {
                break result;
            }
            self.text.forget_glyphs();
        };
        let drawn = renderer.draw(&self.shapes, &mut self.text, &mut self.images, background);
        let wanted = (
            (bounds.size.width.as_f32() * scale).round() as u32,
            (bounds.size.height.as_f32() * scale).round() as u32,
        );
        (result, drawn && renderer.surface().size() == wanted)
    }
}
