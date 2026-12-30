//! The detail a staged texture arrives with.
//!
//! Each staged upload holds its whole texture in video memory until its turn
//! comes. A level's worth at once can fill the card, and what the system then
//! moves out makes every frame, and so the queue, slower. So while more than a
//! frame's worth of uploads waits, a texture arrives at its coarse size and is
//! queued to grow: [`super::reconcile_detail`] brings it to what it should hold
//! as the queue empties, no finer than the views ask for by then.

use std::sync::RwLock;

use pulsar_scenedb::gpu::shared_textures::TextureRequest;
use pulsar_scenedb::gpu::{GpuMirrorHandle, TextureStore};
use pulsar_settings::project::StreamingPolicy;

use super::{
    BoundKey, LoadedTexture, RESIDENT, bound_registry, coarse_level, levels_dropped_for,
    store_address,
};
use crate::cooked_texture::CookFormat;

/// Frames of uploads that may wait before a new version of a texture shown
/// sharp arrives coarse too: half a second's worth at 60 frames a second.
const REPLACE_SHARP_FRAMES: u64 = 32;
/// The most bytes that is, however large the budget of a frame: each waiting
/// upload holds its whole texture beside the one it replaces.
const REPLACE_SHARP_BYTES: u64 = 128 << 20;

/// What a store shows of a texture that is about to be bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// Nothing, or no more than its coarse size.
    Coarse,
    /// This very version, which waits for its turn to change.
    Queued,
    /// Another version or this one, finer than its coarse size.
    Sharp,
}

/// The coarse first level that `image`, asked for from the level `request`
/// starts at, has to arrive at for now; `None` when it may arrive as asked.
pub(super) fn held_back_level(
    mirror: &GpuMirrorHandle,
    request: TextureRequest,
    image: &LoadedTexture,
    format: CookFormat,
) -> Option<u32> {
    let coarse_size = image.held.values.coarse_size;
    if coarse_size == 0 {
        return None;
    }
    let coarse = coarse_level(image.width, image.height, coarse_size);
    if coarse <= request.first_level {
        return None;
    }
    let store = mirror.texture_store()?;
    let policy = crate::texture_policy::current();
    let key = (store_address(&store), request.asset, request.variant);
    let held_back = match shown(key, request.revision, format, coarse_size) {
        // Its finer levels are not for the binding thread to read.
        Shown::Queued => true,
        // It is replaced sharp, unless so many come at once (a changed quality
        // preset) that they would fill the card.
        Shown::Sharp => uploads_wait(&store, &policy, REPLACE_SHARP_FRAMES),
        Shown::Coarse => upload_queue_full(&store, &policy),
    };
    held_back.then_some(coarse)
}

/// Queue a texture that arrived coarse to grow.
pub(super) fn queue_to_grow(mirror: &GpuMirrorHandle, request: TextureRequest) {
    if let Some(store) = mirror.texture_store()
        && let Ok(mut registry) = bound_registry().lock()
    {
        registry.push_work((store_address(&store), request.asset, request.variant));
    }
}

/// What `key`'s store shows of the texture whose `version` is to be bound.
fn shown(key: BoundKey, version: u64, format: CookFormat, coarse_size: u32) -> Shown {
    let Ok(registry) = bound_registry().lock() else {
        return Shown::Coarse;
    };
    let Some(entry) = registry
        .entries
        .get(&key)
        .filter(|entry| entry.vacancy == RESIDENT)
    else {
        return Shown::Coarse;
    };
    if entry.queued && entry.version == version {
        return Shown::Queued;
    }
    // The size of the version shown, which the new one may not have.
    let (width, height) = (entry.width, entry.height);
    let coarse = coarse_level(width, height, coarse_size);
    if entry.level < levels_dropped_for(format, width, height, coarse) {
        Shown::Sharp
    } else {
        Shown::Coarse
    }
}

/// Whether the staged uploads of `store` hold more than one frame of
/// `streaming.texture_upload_budget_kb` (0: never full).
pub(super) fn upload_queue_full(store: &RwLock<TextureStore>, policy: &StreamingPolicy) -> bool {
    uploads_wait(store, policy, 1)
}

/// Whether the staged uploads of `store` hold more than `frames` frames of
/// `streaming.texture_upload_budget_kb` (0: never). For more than one frame
/// the limit is at most [`REPLACE_SHARP_BYTES`].
fn uploads_wait(store: &RwLock<TextureStore>, policy: &StreamingPolicy, frames: u64) -> bool {
    let frame = policy.texture_upload_budget_kb * 1024;
    let most = (frame * frames).min(REPLACE_SHARP_BYTES).max(frame);
    frame != 0 && store.read().map_or(0, |store| store.staged_backlog().1) > most
}

#[cfg(test)]
mod tests {
    use super::super::shared_upload_tests::{
        UNLIMITED, context, finish_uploads, images, resident_bytes, scene, set_budget_mb,
        streaming_settings,
    };
    use super::super::{
        DetailReport, detail_pending, pin_detail_bias, reconcile_detail_within,
        resident_slot_staged,
    };
    use super::*;
    use crate::cooked_texture::TextureUse;
    use engine_state::settings::ConfigValue;
    use pulsar_scenedb::AssetId;
    use pulsar_scenedb::gpu::EngineGpuContext;
    use std::sync::{Arc, MutexGuard};

    /// Four 512 texel images and a store to bind them in, under an upload
    /// budget of `kb` a frame that is put back at the end.
    struct Level {
        ctx: EngineGpuContext,
        scene: GpuMirrorHandle,
        textures: Arc<RwLock<TextureStore>>,
        images: Vec<(AssetId, LoadedTexture)>,
        slots: Vec<u32>,
        budget: ConfigValue,
        _files: tempfile::TempDir,
        _detail: MutexGuard<'static, ()>,
    }

    impl Drop for Level {
        fn drop(&mut self) {
            let _ = streaming_settings().set("texture_upload_budget_kb", self.budget.clone());
        }
    }

    impl Level {
        fn new(tag: &str, kb: i64) -> Option<Self> {
            let detail = crate::texture_detail::TEST_LOCK
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let ctx = context()?;
            let files = tempfile::tempdir().unwrap();
            let images = images(files.path(), tag, 4, 512);
            let (scene, textures) = scene(&ctx);
            set_budget_mb(0);
            pin_detail_bias(0);
            let budget = streaming_settings()
                .get("texture_upload_budget_kb")
                .unwrap();
            let level = Self {
                ctx,
                scene,
                textures,
                images,
                slots: Vec::new(),
                budget,
                _files: files,
                _detail: detail,
            };
            level.set_upload_budget(kb);
            Some(level)
        }

        fn set_upload_budget(&self, kb: i64) {
            streaming_settings()
                .set("texture_upload_budget_kb", kb)
                .unwrap();
        }

        /// Bind `version` of every image in one go.
        fn bind(&mut self, version: u64) {
            self.slots = self
                .images
                .iter()
                .map(|(id, image)| {
                    resident_slot_staged(*id, version, image, TextureUse::Color, &self.scene)
                        .unwrap()
                })
                .collect();
        }

        fn waiting_bytes(&self) -> u64 {
            self.textures.read().unwrap().staged_backlog().1
        }

        /// The width of each texture once every upload is written.
        fn widths(&self) -> Vec<u32> {
            finish_uploads(&self.ctx, &self.textures);
            let store = self.textures.read().unwrap();
            let width = |&slot: &u32| store.texture(slot).unwrap().width();
            self.slots.iter().map(width).collect()
        }

        /// Reconcile until every texture is sharp.
        fn grow(&self) {
            let mut calls = 0;
            while self.widths() != [512; 4] {
                let report = reconcile_detail_within(&self.scene, UNLIMITED);
                assert!(report.grown <= 1, "each fills the queue: {report:?}");
                calls += 1;
                assert!(calls < 200, "it does not converge: {report:?}");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }

    #[test]
    fn textures_arrive_coarse_while_the_upload_queue_is_full_and_grow_after() {
        let Some(mut level) = Level::new("arrive-coarse", 64) else {
            return;
        };
        level.bind(1);
        let waiting = level.waiting_bytes();
        assert_eq!(
            level.widths(),
            [512, 128, 128, 128],
            "only the first found room"
        );
        let full = resident_bytes(&level.textures, &level.slots[..1]);
        assert!(
            waiting < full * 2,
            "{waiting} bytes wait for textures of {full}"
        );

        level.bind(1);
        assert_eq!(
            level.widths(),
            [512, 128, 128, 128],
            "bound again, they still wait for their turn"
        );
        assert_eq!(level.waiting_bytes(), 0);
        assert!(
            detail_pending(&level.scene),
            "no upload waits, but three textures still grow"
        );

        level.grow();
        assert_eq!(
            reconcile_detail_within(&level.scene, UNLIMITED),
            DetailReport::default(),
            "all as they should be"
        );
        assert!(!detail_pending(&level.scene));
    }

    #[test]
    fn a_new_version_of_a_sharp_texture_arrives_coarse_only_behind_a_long_queue() {
        let Some(mut level) = Level::new("arrive-replaced", 0) else {
            return;
        };
        level.bind(1);
        assert_eq!(level.widths(), [512; 4], "a budget of 0 holds nothing back");

        level.set_upload_budget(64);
        level.bind(2);
        assert_eq!(
            level.widths(),
            [512; 4],
            "a full queue does not blur what is sharp"
        );

        level.set_upload_budget(1);
        level.bind(3);
        assert_eq!(level.widths(), [512, 128, 128, 128]);
        level.bind(4);
        assert_eq!(
            level.widths(),
            [512, 128, 128, 128],
            "shown coarse, the next version waits as a new texture does"
        );
    }
}
