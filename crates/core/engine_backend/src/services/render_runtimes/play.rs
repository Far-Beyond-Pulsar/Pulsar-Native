//! What Play asks of the editor's renderers. A game draws the same scene with a
//! renderer of its own: the scene's GPU copy (SceneDB's mirror and its
//! textures) is shared, but graph targets, pass buffers, derivations and the
//! plugins' host parts (their streamed content) exist once per
//! renderer. While a claim is held, every runtime whose output is hidden frees
//! those (`scheduler::hidden_step`) and builds them again once the claim ends.
//! A runtime shown beside the game keeps drawing.

use std::sync::atomic::Ordering;

use super::RenderRuntimes;
use crate::services::vram::{self, VramSnapshot};

/// How much of the OS's video memory budget Play may be expected to fill
/// before the hidden renderers make room: content keeps streaming in after the
/// load, and the allocator's blocks are not full.
const BUDGET_PERCENT: u64 = 80;

/// `editor.viewport.release_during_play`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseDuringPlay {
    /// When a second renderer would not fit the video memory budget.
    #[default]
    WhenLow,
    Always,
    Never,
}

impl ReleaseDuringPlay {
    fn parse(value: &str) -> Self {
        match value {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::WhenLow,
        }
    }

    fn from_settings() -> Self {
        engine_state::settings::global_config()
            .get(
                engine_state::settings::NS_EDITOR,
                "viewport",
                "release_during_play",
            )
            .ok()
            .and_then(|value| value.as_str().ok().map(Self::parse))
            .unwrap_or_default()
    }

    /// `video`: the budget and the current use in bytes, `None` where the OS
    /// does not say. `second`: what the game's renderer is expected to take.
    fn releases(self, video: Option<(u64, u64)>, second: u64) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::WhenLow => video.is_some_and(|(budget, used)| {
                used.saturating_add(second) > budget / 100 * BUDGET_PERCENT
            }),
        }
    }
}

/// The video memory that exists once per renderer: what Helio and the
/// plugins' host parts allocated (`helio_core::vram`'s owners). SceneDB's is
/// the scene's, shared by every renderer on it.
fn renderer_bytes(snapshot: &VramSnapshot) -> u64 {
    snapshot
        .devices
        .iter()
        .flat_map(|device| &device.blocks)
        .flat_map(|block| &block.allocations)
        .filter(|allocation| {
            allocation.owner.as_deref().is_some_and(|owner| {
                owner.starts_with("Helio") || owner.starts_with("Renderer host")
            })
        })
        .map(|allocation| allocation.size)
        .sum()
}

/// Held by the host of a running game; dropping it (after the game shut down)
/// lets the freed renderers build again.
pub struct PlayClaim {
    service: &'static RenderRuntimes,
    device: wgpu::Device,
}

impl Drop for PlayClaim {
    fn drop(&mut self) {
        // What the game held is reclaimed before anything builds again.
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        self.service.play.fetch_sub(1, Ordering::AcqRel);
        self.service.wake();
    }
}

impl RenderRuntimes {
    /// A game is about to build its renderer on `device`: the claim that
    /// frees the hidden renderers for it, or `None` when
    /// `editor.viewport.release_during_play` says they keep what they hold.
    /// Not for a frame: it may wait for the GPU and reads every allocation.
    pub fn claim_for_play(&'static self, device: &wgpu::Device) -> Option<PlayClaim> {
        self.claim_for_play_as(ReleaseDuringPlay::from_settings(), device)
    }

    pub(super) fn claim_for_play_as(
        &'static self,
        policy: ReleaseDuringPlay,
        device: &wgpu::Device,
    ) -> Option<PlayClaim> {
        let (video, second) = if policy == ReleaseDuringPlay::WhenLow {
            // What a game stopped for a reload held does not count.
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            (
                vram::query_video_memory().map(|video| video.local),
                renderer_bytes(&vram::snapshot(false)),
            )
        } else {
            (None, 0)
        };
        if !policy.releases(video, second) {
            return None;
        }
        tracing::info!(
            "Play: hidden viewports free their renderers ({policy:?}; budget and use in bytes: \
             {video:?}, one renderer's: {second})"
        );
        self.play.fetch_add(1, Ordering::AcqRel);
        self.wake();
        Some(PlayClaim {
            service: self,
            device: device.clone(),
        })
    }

    pub(super) fn is_playing(&self) -> bool {
        self.play.load(Ordering::Acquire) > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::vram::{VramAllocation, VramBlock, VramDevice};

    const GB: u64 = 1 << 30;

    #[test]
    fn hidden_renderers_are_freed_only_when_a_second_one_would_not_fit() {
        let policy = ReleaseDuringPlay::WhenLow;
        // An 8 GB card, 3.5 GB in use, 3 GB of it the renderer's.
        assert!(policy.releases(Some((7 * GB, 7 * GB / 2)), 3 * GB));
        // A 24 GB card with the same level keeps every renderer.
        assert!(!policy.releases(Some((23 * GB, 7 * GB / 2)), 3 * GB));
        // No budget to judge by.
        assert!(!policy.releases(None, 3 * GB));
        assert!(ReleaseDuringPlay::Always.releases(None, 0));
        assert!(!ReleaseDuringPlay::Never.releases(Some((GB, GB)), GB));
    }

    #[test]
    fn the_setting_reads_its_three_values() {
        for (value, policy) in [
            ("when_low", ReleaseDuringPlay::WhenLow),
            ("always", ReleaseDuringPlay::Always),
            ("never", ReleaseDuringPlay::Never),
        ] {
            assert_eq!(ReleaseDuringPlay::parse(value), policy);
        }
    }

    #[test]
    fn a_second_renderer_is_counted_without_the_scenes_shared_memory() {
        let allocation = |owner: Option<&str>, size| VramAllocation {
            owner: owner.map(str::to_owned),
            name: "a".into(),
            offset: 0,
            size,
        };
        let snapshot = VramSnapshot {
            devices: vec![VramDevice {
                index: 0,
                allocated: 10,
                reserved: 10,
                blocks: vec![VramBlock {
                    size: 10,
                    allocations: vec![
                        allocation(Some("Helio/shadow"), 1),
                        allocation(Some("Renderer host/streaming"), 2),
                        allocation(Some("SceneDB"), 4),
                        allocation(None, 8),
                    ],
                }],
            }],
            ..Default::default()
        };
        assert_eq!(renderer_bytes(&snapshot), 3);
    }
}
