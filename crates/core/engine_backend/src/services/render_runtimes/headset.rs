//! What a headset session asks of the other renderers. A headset draws the
//! level twice a frame; drawing it again for the desktop is more than the GPU
//! can spare. While the headset shows frames, the viewport it was entered
//! from shows one of its eyes instead, and every other runtime waits.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use super::{global, RenderRuntimes, SharedRenderer};

/// A picture older than this means the headset is not drawing (taken off):
/// everything draws for itself again.
const FRESH: Duration = Duration::from_secs(1);

/// An eye's picture, for the viewport to show.
#[derive(Clone, Debug)]
pub struct Picture {
    pub view: wgpu::TextureView,
    pub size: [u32; 2],
}

/// What a runtime's renderer is to do.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Share<P> {
    /// Draw as usual.
    Draw,
    /// Show this instead of drawing the level.
    Mirror(P),
    /// Draw nothing; the last frame stays.
    Wait,
}

/// A headset session's standing claim.
pub(crate) struct Claim<P> {
    /// Tells a session's claim from a later one's.
    id: u64,
    viewport: Weak<std::sync::Mutex<crate::services::gpu_renderer::GpuRenderer>>,
    latest: Option<(P, Instant)>,
}

impl<P: Clone> Claim<P> {
    fn share(&self, renderer: &SharedRenderer, now: Instant) -> Share<P> {
        match &self.latest {
            Some((picture, shown)) if now.saturating_duration_since(*shown) < FRESH => {
                if std::ptr::eq(self.viewport.as_ptr(), Arc::as_ptr(renderer)) {
                    Share::Mirror(picture.clone())
                } else {
                    Share::Wait
                }
            }
            _ => Share::Draw,
        }
    }
}

/// Held by a headset session while it runs; dropping it lets everything draw
/// again.
pub struct HeadsetClaim {
    service: &'static RenderRuntimes,
    id: u64,
}

impl HeadsetClaim {
    /// The headset drew a frame, of which `picture` is an eye.
    pub fn show(&self, picture: Picture) {
        let mut claim = self.service.headset.lock();
        if let Some(claim) = claim.as_mut().filter(|claim| claim.id == self.id) {
            claim.latest = Some((picture, Instant::now()));
        }
    }
}

impl Drop for HeadsetClaim {
    fn drop(&mut self) {
        let mut claim = self.service.headset.lock();
        if claim.as_ref().is_some_and(|claim| claim.id == self.id) {
            *claim = None;
        }
        drop(claim);
        self.service.wake();
    }
}

impl RenderRuntimes {
    /// A headset session entered from `viewport`'s renderer. One at a time:
    /// a later claim replaces an earlier one.
    pub fn claim_for_headset(&'static self, viewport: &SharedRenderer) -> HeadsetClaim {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.headset.lock() = Some(Claim {
            id,
            viewport: Arc::downgrade(viewport),
            latest: None,
        });
        HeadsetClaim {
            service: global(),
            id,
        }
    }

    /// Whether a headset session was entered from `renderer`'s viewport.
    pub(super) fn is_headset_viewport(&self, renderer: &SharedRenderer) -> bool {
        self.headset
            .lock()
            .as_ref()
            .is_some_and(|claim| std::ptr::eq(claim.viewport.as_ptr(), Arc::as_ptr(renderer)))
    }

    pub(super) fn headset_share(&self, renderer: &SharedRenderer) -> Share<Picture> {
        self.headset
            .lock()
            .as_ref()
            .map_or(Share::Draw, |claim| claim.share(renderer, Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::gpu_renderer::GpuRendererBuilder;

    #[test]
    fn while_the_headset_draws_its_viewport_mirrors_and_the_rest_wait() {
        let renderer = || Arc::new(std::sync::Mutex::new(GpuRendererBuilder::new(1, 1).build()));
        let (viewport, other) = (renderer(), renderer());
        let start = Instant::now();
        let mut claim: Claim<u32> = Claim {
            id: 1,
            viewport: Arc::downgrade(&viewport),
            latest: None,
        };
        // Nothing shown yet (the session is starting): all draw.
        assert_eq!(claim.share(&viewport, start), Share::Draw);
        assert_eq!(claim.share(&other, start), Share::Draw);
        claim.latest = Some((7, start));
        assert_eq!(claim.share(&viewport, start), Share::Mirror(7));
        assert_eq!(claim.share(&other, start), Share::Wait);
        // The headset stopped drawing.
        let later = start + FRESH;
        assert_eq!(claim.share(&viewport, later), Share::Draw);
        assert_eq!(claim.share(&other, later), Share::Draw);
    }
}
