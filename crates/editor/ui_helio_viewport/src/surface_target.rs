//! The UI triple buffer as a render runtime's output.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::services::render_runtimes::FrameTarget;
use gpui::WgpuSurfaceHandle;

/// Fallback refresh when the platform reports none.
pub const FALLBACK_REFRESH_HZ: f64 = 60.0;

/// A [`WgpuSurfaceHandle`] (wgpui's triple buffer) as a runtime's output. The
/// runtime draws into its back buffer under its submit permission, publishes
/// the frame silently and bumps `frames_published`, which the view's frame
/// pump watches to repaint only that view.
///
/// It is always ready: a frame replaces one the window has not shown yet, so
/// the runtime draws at its own pace (`render_runtimes::PacingPolicy`) and
/// never waits for the window, nor the window for it.
pub struct SurfaceTarget {
    surface: WgpuSurfaceHandle,
    frames_published: Arc<AtomicU64>,
    /// The display's refresh in millihertz, written by the view (0: unknown).
    display_refresh_millihertz: Arc<AtomicU32>,
    /// Called after each published frame, on the thread that drew it.
    on_publish: Option<Box<dyn Fn() + Send + Sync>>,
}

impl SurfaceTarget {
    /// Call `observer` after each frame this target publishes.
    pub fn on_publish(mut self, observer: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_publish = Some(Box::new(observer));
        self
    }

    pub fn new(
        surface: WgpuSurfaceHandle,
        frames_published: Arc<AtomicU64>,
        display_refresh_millihertz: Arc<AtomicU32>,
    ) -> Self {
        // wgpui holds the device's lost and error callbacks; the renderer
        // reads the loss from wgpui's flag instead of taking them.
        engine_backend::services::device_loss::DeviceLoss::adopt(
            surface.device(),
            surface.device_lost_flag(),
        );
        // The window's device is the engine's: GPU work with no surface of its
        // own (a tool's thumbnails) runs on it, not on a second one.
        engine_backend::services::render_runtimes::global()
            .offer_device(surface.device().clone(), surface.queue().clone());
        // So is its submit permission, for GPU work with no surface of its
        // own (a headset's frames).
        let lock = surface.submit_lock();
        engine_backend::services::render_runtimes::global().offer_submit_gate(Arc::new(
            move |exclusive, work| {
                if exclusive {
                    let _guard = lock.write();
                    work();
                } else {
                    let _guard = lock.read();
                    work();
                }
            },
        ));
        Self {
            surface,
            frames_published,
            display_refresh_millihertz,
            on_publish: None,
        }
    }
}

impl FrameTarget for SurfaceTarget {
    fn device(&self) -> wgpu::Device {
        self.surface.device().clone()
    }

    fn queue(&self) -> wgpu::Queue {
        self.surface.queue().clone()
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.surface.format()
    }

    fn size(&self) -> (u32, u32) {
        self.surface.size()
    }

    fn is_lost(&self) -> bool {
        self.surface.is_device_lost()
    }

    fn frame_interval(&self) -> Duration {
        let millihertz = self.display_refresh_millihertz.load(Ordering::Relaxed);
        let hz = if millihertz > 0 {
            f64::from(millihertz) / 1000.0
        } else {
            FALLBACK_REFRESH_HZ
        };
        Duration::from_secs_f64(1.0 / hz.max(1.0))
    }

    fn draw(
        &self,
        draw: &mut dyn FnMut(&wgpu::TextureView, u32, u32) -> Option<wgpu::SubmissionIndex>,
    ) -> bool {
        let submission = {
            // Permission to submit on the shared device, held across the
            // render so a window resize (which reconfigures the swapchain on an
            // idle queue) cannot race it.
            let _guard = self.surface.submit_guard();
            let Some((view, (width, height))) = self.surface.back_view_with_size() else {
                gpui::render_stats::count("helio: no back buffer (skipped)");
                return false;
            };
            draw(&view, width, height)
        };
        let Some(submission) = submission else {
            return false;
        };
        // Silent present: publish for the compositor without a window redraw
        // from this thread; the view's pump repaints just this view when it
        // sees `frames_published` move (Release pairs with its Acquire).
        self.surface.present_synced_silent(Some(submission));
        self.frames_published.fetch_add(1, Ordering::Release);
        self.surface.request_frame();
        if let Some(observer) = &self.on_publish {
            observer();
        }
        true
    }
}
