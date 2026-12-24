//! Textures something renders into while the game runs, named `live:<name>`
//! (Pulsar-Native#2465): a second camera's picture, a generated image. A
//! consumer (a widget image, a material graph's texture read) names one like
//! any other texture; a producer publishes the pixels. Neither knows the other,
//! and this module knows no object kind.
//!
//! The name is one slot of the scene's texture store, the same table every
//! material and widget reads. The first consumer reserves it with a 1x1 black,
//! transparent placeholder; a producer later puts its own texture under the
//! same handle (`TextureStore::replace`), so rows that hold the handle show it
//! without being written again. Order does not matter.
//!
//! **Demand.** Nothing is produced for a name no consumer asked for. Beyond
//! that, the GPU's texture demand feedback says which textures the frame
//! actually sampled ([`note_sampled`]): while feedback arrives, a name it has
//! not mentioned for [`SEEN_FOR`] is not wanted. Without feedback (turned off,
//! or a pipeline with no feedback passes) a consumed name is always wanted.

use crate::clock::Instant;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use pulsar_scenedb::gpu::{GpuMirrorHandle, TextureStore};

use crate::texture_demand::DemandEntry;

/// What a path starts with to name a live texture.
pub const PREFIX: &str = "live:";

/// The most names one scene's store holds (each takes a slot of the texture
/// table for as long as the store lives).
pub const MAX_PER_STORE: usize = 64;

/// How long a name stays wanted after the feedback last mentioned it, and how
/// long feedback counts as arriving after its last delivery. Longer than the
/// feedback's period and readback ring at a low frame rate.
pub const SEEN_FOR: Duration = Duration::from_secs(2);

/// How long a producer keeps a name after it last asked for it, before another
/// renderer of the same scene may take it over (its view was hidden).
pub const CLAIM_FOR: Duration = Duration::from_millis(500);

/// The name `path` gives, `None` when it is not a live texture's path.
pub fn name_of(path: &str) -> Option<&str> {
    let name = path.trim().strip_prefix(PREFIX)?.trim();
    (!name.is_empty()).then_some(name)
}

/// A live texture as a consumer reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveSlot {
    /// The handle in the scene's texture store.
    pub handle: u32,
    /// The published picture's size in pixels (1x1 until one is published).
    pub size: [u32; 2],
}

struct Entry {
    store: Weak<RwLock<TextureStore>>,
    slot: LiveSlot,
    /// When the feedback last mentioned it.
    seen: Option<Instant>,
    /// Who produces it, and when they last said so.
    producer: Option<(u64, Instant)>,
}

#[derive(Default)]
struct Registry {
    entries: HashMap<(usize, String), Entry>,
    /// When the feedback last delivered, by store.
    delivered: HashMap<usize, Instant>,
    revision: u64,
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn address(store: &Arc<RwLock<TextureStore>>) -> usize {
    Arc::as_ptr(store) as *const () as usize
}

/// Bumped whenever a published picture changes size: what laid something out
/// by that size lays it out again.
pub fn revision() -> u64 {
    registry().revision
}

/// The slot of `name` in `mirror`'s store, for a consumer: reserved with a
/// placeholder on first use. `None` without a texture store, or when the store
/// has no slot left.
pub fn request(mirror: &GpuMirrorHandle, name: &str) -> Option<LiveSlot> {
    let store = mirror.texture_store()?;
    let key = (address(&store), name.to_string());
    let mut registry = registry();
    if let Some(entry) = registry.entries.get(&key) {
        if entry.store.upgrade().is_some() {
            return Some(entry.slot);
        }
    }
    registry
        .entries
        .retain(|_, entry| entry.store.strong_count() > 0);
    let held = registry
        .entries
        .keys()
        .filter(|(of, _)| *of == key.0)
        .count();
    if held >= MAX_PER_STORE {
        tracing::warn!("live texture '{name}': a scene holds at most {MAX_PER_STORE}");
        return None;
    }
    let placeholder = mirror
        .store()
        .device_arc()
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Live Texture Placeholder"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
    let handle = store.write().ok()?.register_shared(placeholder, 0);
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!("live texture '{name}' got no slot: {error:?}");
            return None;
        }
    };
    let slot = LiveSlot {
        handle,
        size: [1, 1],
    };
    registry.entries.insert(
        key,
        Entry {
            store: Arc::downgrade(&store),
            slot,
            seen: None,
            producer: None,
        },
    );
    Some(slot)
}

/// Whether `producer` should render `name` now: a consumer asked for it, it is
/// in view as far as the feedback knows, and no other live producer holds it.
/// Takes the name for `producer`. `Some(true)`: it was not this producer's, so
/// it publishes its texture again. One map lookup.
pub fn wanted(mirror: &GpuMirrorHandle, name: &str, producer: u64) -> Option<bool> {
    let store = mirror.texture_store()?;
    let key = (address(&store), name.to_string());
    let now = Instant::now();
    let mut registry = registry();
    let feedback = registry.delivered.get(&key.0).copied();
    let entry = registry.entries.get_mut(&key)?;
    if entry.store.upgrade().is_none() || !in_view(now, feedback, entry.seen) {
        return None;
    }
    let free = entry
        .producer
        .is_none_or(|(by, at)| by == producer || now.duration_since(at) > CLAIM_FOR);
    if !free {
        return None;
    }
    let taken = entry.producer.is_none_or(|(by, _)| by != producer);
    entry.producer = Some((producer, now));
    Some(taken)
}

fn in_view(now: Instant, delivered: Option<Instant>, seen: Option<Instant>) -> bool {
    let feedback_arrives = delivered.is_some_and(|at| now.duration_since(at) < SEEN_FOR);
    !feedback_arrives || seen.is_some_and(|at| now.duration_since(at) < SEEN_FOR)
}

/// Put `texture` (filterable colour, `TEXTURE_BINDING`, on the store's device)
/// under `name`'s handle. The name must have been requested.
pub fn publish(mirror: &GpuMirrorHandle, name: &str, texture: wgpu::Texture) -> Result<(), String> {
    let store = mirror
        .texture_store()
        .ok_or("the scene has no texture store")?;
    let key = (address(&store), name.to_string());
    let mut registry = registry();
    let entry = registry
        .entries
        .get_mut(&key)
        .ok_or_else(|| format!("nothing reads the live texture '{name}'"))?;
    let size = [texture.width(), texture.height()];
    store
        .write()
        .map_err(|_| "the texture store is poisoned".to_string())?
        .replace(entry.slot.handle, texture, 0)
        .map_err(|error| format!("live texture '{name}': {error:?}"))?;
    let resized = entry.slot.size != size;
    entry.slot.size = size;
    if resized {
        registry.revision += 1;
    }
    Ok(())
}

/// What one delivery of the texture demand feedback measured in `mirror`'s
/// scene (also an empty one).
pub(crate) fn note_sampled(mirror: &GpuMirrorHandle, entries: &[DemandEntry]) {
    let Some(store) = mirror.texture_store() else {
        return;
    };
    let store = address(&store);
    let mut registry = registry();
    if registry.entries.is_empty() {
        return;
    }
    let now = Instant::now();
    registry.delivered.insert(store, now);
    for ((of, _), entry) in &mut registry.entries {
        let id = pulsar_scenedb::gpu::texture_entry::handle_id(entry.slot.handle);
        if *of == store && entries.iter().any(|sampled| sampled.id == id) {
            entry.seen = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_prefix_names_a_live_texture() {
        assert_eq!(name_of("live:globe"), Some("globe"));
        assert_eq!(name_of("  live: cam 1 "), Some("cam 1"));
        assert_eq!(name_of("live:"), None);
        assert_eq!(name_of("textures/live.png"), None);
        assert_eq!(name_of(""), None);
    }

    #[test]
    fn a_name_is_in_view_without_feedback_and_only_when_seen_with_it() {
        let now = Instant::now() + SEEN_FOR * 4;
        let recent = Some(now - SEEN_FOR / 2);
        let old = Some(now - SEEN_FOR * 2);
        assert!(in_view(now, None, None), "no feedback: consumed is wanted");
        assert!(in_view(now, old, None), "feedback stopped: the same");
        assert!(!in_view(now, recent, None), "feedback never mentioned it");
        assert!(!in_view(now, recent, old), "no longer on screen");
        assert!(in_view(now, recent, recent));
    }
}
