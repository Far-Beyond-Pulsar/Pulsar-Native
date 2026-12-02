//! Per-texture demand: which mip level of each texture the views need, and
//! the policy that turns it into what is resident.
//!
//! Whoever measures demand (the GPU feedback of the material sampling path)
//! calls [`submit`] with what it saw; this module owns everything after that.
//! The measurement names a texture by its slot in the scene's texture table,
//! as the material rows do, and by the slot's [`slot_generation`], so a slot
//! that has since been given to another texture is never misattributed.
//!
//! # Policy
//!
//! For each submitted `(slot, needed_mip)`:
//!
//! - the wanted first level is `needed_mip - margin`: `streaming.texture_demand_margin_levels`
//!   (1) levels finer than measured, so the texture is never caught short by the
//!   camera moving;
//! - it is clamped between the *floor* from above and the coarse tier from
//!   below. The finest level a texture may hold is set by the project's budget
//!   (`streaming.texture_vram_budget_mb` raises it for every texture under
//!   pressure) and by the component's own size limit: demand only ever holds
//!   less than that, never more. The coarsest is the level whose longest side is
//!   `streaming.coarse_texture_size`, so a texture seen once never falls below
//!   a recognisable picture;
//! - a finer level than the one held is grown at once (a new texture over the
//!   wider range takes the same slot when its upload is whole, the shared levels
//!   copied on the GPU); a coarser one is dropped only after
//!   [`SHRINK_DELAY`] (`streaming.texture_demand_shrink_delay_ms`) with no request for the
//!   level held or finer, and a texture no request names for that long falls to the coarse tier. A demand that
//!   flickers between two levels therefore holds the finer;
//! - the demand is merged over every scene (store) that shows the texture: it
//!   holds the finest level any of them needs. The timers run on a feedback
//!   clock that only advances while feedback arrives ([`submit`], [`delivered`]),
//!   so a stream that stopped freezes demand;
//! - a texture nothing has ever submitted a demand for is not touched: it stays
//!   at what the budget allows, as before demand existed.
//!
//! All of these numbers are project settings (`streaming.texture_demand_*`,
//! `texture_feedback_max_step_ms`, `texture_evict_*`; `.agents/SETTINGS.md`,
//! "Texture streaming settings"), read through [`crate::texture_policy`]: the
//! constants here are their defaults. `streaming.texture_demand_enabled` off
//! makes [`submit`] a no-op: only the budget's bias decides, as before demand
//! existed.
//!
//! Work is bounded per call by `streaming.asset_bind_max_per_frame` and
//! `streaming.asset_bind_budget_ms` ([`crate::texture_assets::reconcile_detail`]
//! does the rest each frame), a texture whose upload is in flight is left alone
//! until it is whole (counted as `busy`), and nothing here waits for a cook.

/// How long a texture holds a level that no request has asked for before it
/// is trimmed to the coarser level the requests ask for. The default of
/// `streaming.texture_demand_shrink_delay_ms`, which the policy applies
/// ([`crate::texture_policy`]).
pub const SHRINK_DELAY: std::time::Duration =
    std::time::Duration::from_millis(pulsar_settings::project::streaming::defaults::DEMAND_SHRINK_DELAY_MS);

/// How often the textures with a demand are looked at for [`SHRINK_DELAY`]
/// expiring: the timers have no event, so they are polled this often, and only
/// while some texture has a demand.
pub const SCAN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(
    pulsar_settings::project::streaming::defaults::DEMAND_SCAN_INTERVAL_MS,
);

/// The mip level of one texture some view needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandEntry {
    /// The texture's slot in the scene's texture table.
    pub slot: u32,
    /// The slot's generation when the measurement was made
    /// ([`slot_generation`]).
    pub generation: u32,
    /// The finest level any view samples, in the texture's own full chain
    /// (0 is the finest).
    pub needed_mip: u8,
}

/// What a [`submit`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DemandReport {
    /// Entries that named a live texture and were taken into account.
    pub applied: usize,
    /// Entries for a slot that no longer holds the texture measured (another
    /// generation, or no texture bound).
    pub ignored_stale: usize,
    /// Textures that now want a finer level than they hold.
    pub queued_grow: usize,
    /// Textures that now want a coarser level than they hold.
    pub queued_trim: usize,
    /// Textures whose change had to wait because their upload is in flight.
    pub busy: usize,
}

/// Tell the residency which level of which textures the views need.
///
/// Cheap when nothing changes: a registry lock and one hash lookup per entry.
/// Call it on the frame thread (it may start the uploads that grow a texture,
/// within the frame's asset-binding budget).
pub fn submit(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    entries: &[DemandEntry],
) -> DemandReport {
    crate::texture_assets::submit_demand(mirror, entries)
}

/// The generation of the texture bound at `slot` in `mirror`'s texture table,
/// or `None` when no texture the residency knows is bound there. It changes
/// whenever the slot is given to a different texture, so a measurement taken
/// with it is recognised as stale after that. Read it when the measurement is
/// made (when its readback is issued), and put it in the [`DemandEntry`].
pub fn slot_generation(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle, slot: u32) -> Option<u32> {
    crate::texture_assets::slot_generation(mirror, slot)
}

/// What a measurement needs to know about the texture bound at a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotState {
    /// [`slot_generation`].
    pub generation: u32,
    /// The finest level of the full chain the texture in the slot holds right
    /// now (0 when it holds the whole chain). A shader that counts levels from
    /// the bound texture's first level adds this to get [`DemandEntry::needed_mip`].
    pub first_level: u32,
    /// The slot shows the texture itself, whole. False while it shows the
    /// fallback (a view of 1 by 1 texels: a footprint measured against it
    /// says nothing about which level is needed): vacated, or its first upload
    /// is not whole yet. `first_level` is then the level last asked for, where it
    /// comes back. A measurement of a slot that is not resident must not be read
    /// as a level: it only says a view still names the texture.
    pub resident: bool,
}

/// [`SlotState`] of the texture at `slot`, or `None` when none is bound.
pub fn slot_state(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle, slot: u32) -> Option<SlotState> {
    let mut out = Vec::with_capacity(1);
    slot_states(mirror, [slot], &mut out);
    out.pop().flatten()
}

/// [`slot_state`] for many slots with one registry lock and one table lock:
/// `out` gets one entry per slot, in order (cleared first). For the up to a few
/// thousand slots a frame's measurement covers.
pub fn slot_states(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    slots: impl IntoIterator<Item = u32>,
    out: &mut Vec<Option<SlotState>>,
) {
    crate::texture_assets::slot_states(mirror, slots, out)
}

/// A frame of feedback arrived for `mirror`'s device, whether or not it named
/// any texture. [`submit`] counts as one, so a consumer that calls it every
/// delivered frame (also with no entries) need not call this.
///
/// The timers of the policy (the delay before a held level is dropped, the time
/// before an unnamed texture falls to the coarse tier) run on the time feedback
/// was arriving, at most [`MAX_FEEDBACK_STEP`] of it per delivery: a stream that
/// stopped (a hidden or minimised viewport, a stalled readback) freezes demand
/// instead of making every texture look unrequested.
pub fn delivered(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle) {
    crate::texture_assets::feedback_delivered(mirror)
}

/// The most feedback time one delivery adds, however long it has been since the
/// one before.
pub const MAX_FEEDBACK_STEP: std::time::Duration = std::time::Duration::from_millis(
    pulsar_settings::project::streaming::defaults::FEEDBACK_MAX_STEP_MS,
);
