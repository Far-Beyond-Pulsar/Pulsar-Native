//! The timeline's GPU surface: made when the view renders, drawn when the
//! window paints it, and redrawn alone while the user pans or zooms.

use gpui::{Bounds, Context, Pixels, WgpuSurfaceHandle, Window};
use profiling_store::Request;
use ui::PixelsExt as _;

use super::gpu::{DrawList, GraphRenderer, Instance, TextCache};
use super::{timeline, SessionView};

/// How long after the last wheel step the rest of the window catches up.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Default)]
pub struct GraphState {
    renderer: Option<GraphRenderer>,
    text: TextCache,
    shapes: Vec<Instance>,
    /// Where the window last put the timeline.
    bounds: Option<Bounds<Pixels>>,
}

impl GraphState {
    /// The surface to show, made on the window's device and made anew after
    /// that device is lost.
    pub fn surface(&mut self, window: &mut Window) -> Option<WgpuSurfaceHandle> {
        if self
            .renderer
            .as_ref()
            .is_some_and(|r| r.surface().is_device_lost())
        {
            self.renderer = None;
            // The glyphs were in the lost device's texture.
            self.text.forget_glyphs();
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
            self.renderer = Some(GraphRenderer::new(surface));
            self.text.forget_glyphs();
        }
        self.renderer.as_ref().map(|r| r.surface().clone())
    }

    /// Take what only a paint of the window knows.
    pub fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.bounds = Some(bounds);
        self.text
            .prepare(window.text_style().font(), window.scale_factor());
    }

    /// Draw the scene into the surface. The flag is false when what shows is
    /// not final: the surface is not yet the timeline's size.
    pub fn draw(
        &mut self,
        scene: &timeline::Scene,
        window: &Window,
    ) -> (timeline::Painted, Vec<Request>, bool) {
        let (Some(bounds), Some(renderer)) = (self.bounds, self.renderer.as_mut()) else {
            return (timeline::Painted::default(), Vec::new(), false);
        };
        let scale = window.scale_factor();
        let mut result;
        let mut attempts = 0;
        loop {
            let mut list = DrawList::new(window, &mut self.text, &mut self.shapes, bounds, scale);
            result = timeline::paint(scene, bounds, &mut list);
            attempts += 1;
            // A full glyph texture starts over, with only what this view needs.
            if !self.text.full || attempts > 1 {
                break;
            }
            self.text.forget_glyphs();
        }
        let drawn = renderer.draw(&self.shapes, &mut self.text, scene.palette.background);
        let wanted = (
            (bounds.size.width.as_f32() * scale).round() as u32,
            (bounds.size.height.as_f32() * scale).round() as u32,
        );
        let complete = drawn && renderer.surface().size() == wanted;
        (result.0, result.1, complete)
    }
}

impl SessionView {
    /// Show a pan or zoom by redrawing the timeline's surface and asking the
    /// window to present its last UI again: nothing is laid out or repainted.
    pub(super) fn redraw_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scene = self.timeline_scene(cx);
        let (result, missing, complete) = self.graph.borrow_mut().draw(&scene, window);
        if !complete {
            cx.notify();
            return;
        }
        *self.painted.borrow_mut() = result;
        window.refresh_buffers();
        if !missing.is_empty() {
            self.request(missing, cx);
        }
    }

    /// Once the view stops moving, redraw what describes it.
    pub(super) fn settle_later(&mut self, cx: &mut Context<Self>) {
        // Replacing the pending task drops its timer.
        self.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }
}
