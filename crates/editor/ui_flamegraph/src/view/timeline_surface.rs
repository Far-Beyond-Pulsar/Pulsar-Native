//! The timeline's GPU surface ([`ui_gpu_canvas`]): made when the view
//! renders, drawn when the window paints it, and redrawn alone while the user
//! pans or zooms.

use gpui::{Bounds, Context, Pixels, WgpuSurfaceHandle, Window};
use profiling_store::Request;
use ui_gpu_canvas::GpuCanvas;

use super::{timeline, SessionView};

/// How long after the last wheel step the rest of the window catches up.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Default)]
pub struct GraphState {
    canvas: GpuCanvas,
}

impl GraphState {
    pub fn surface(&mut self, window: &mut Window) -> Option<WgpuSurfaceHandle> {
        self.canvas.surface(window)
    }

    pub fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.canvas.prepare(bounds, window);
    }

    /// Draw the scene into the surface. The flag is false when what shows is
    /// not final: the surface is not yet the timeline's size.
    pub fn draw(
        &mut self,
        scene: &timeline::Scene,
        window: &Window,
    ) -> (timeline::Painted, Vec<Request>, bool) {
        let ((painted, missing), complete) =
            self.canvas
                .draw(window, scene.palette.background, |list, bounds| {
                    timeline::paint(scene, bounds, list)
                });
        (painted, missing, complete)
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
