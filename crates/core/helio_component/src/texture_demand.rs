//! Per-texture demand: which mip level of each texture the views need, and
//! the policy that turns it into what is resident.
//!
//! Whoever measures demand (the GPU feedback of the material sampling path)
//! calls [`submit`] with what it saw; this module owns everything after that.
//! The measurement names a texture by its virtual id in the scene's texture store
//! (the id of the handle the material rows hold), with the level it needs counted in
//! the texture's whole chain: nothing about which physical slot the texture was in
//! when it was measured matters, so a texture that gave its video memory back
//! (evicted) is named, and revived, like any other.
//!
//! # Policy
//!
//! For each submitted `(id, needed_mip)`:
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
//!   wider range takes the same handle (and physical slot) when its upload is whole, the shared levels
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
//! `texture_feedback_max_step_ms`, `texture_evict_*`; `docs/public/docs/engine-dev/foundations/settings.md`,
//! "Texture streaming settings"), read through [`crate::texture_policy`]: the
//! constants here are their defaults. `streaming.texture_demand_enabled` off
//! makes [`submit`] a no-op: only the budget's bias decides, as before demand
//! existed.
//!
//! # Predicted demand
//!
//! `streaming.texture_demand_prediction` (default `off`) asks for a finer level
//! than the views measured, before a view needs it:
//!
//! - `mip_trend`: per device texture a ring of its last four measured levels
//!   (one sample per 200 ms of feedback time, the finest of the requests of
//!   that moment). While the samples fall without rising, the drop is
//!   extrapolated `streaming.texture_demand_predict_lead_ms` ahead; past the
//!   hysteresis (`..._hysteresis_pct` of a level) the texture is asked
//!   `ceil(drop)` levels finer, at most `..._max_levels`. The floor, the
//!   budget and the group's own size limit apply on top as to any demand, so
//!   a prediction never exceeds them. Memory never drops sooner because of it:
//!   a prediction only adds a finer level and lapses on its own timer;
//! - `mip_trend_and_view` and `camera_view`: also (or only) the levels of an
//!   extrapolated feedback view, which the renderer submits through
//!   [`submit_predicted`]. The view does not exist yet: these modes act as
//!   `mip_trend` and say so once in the log.
//!
//! A level held only by a prediction is marked in [`crate::texture_report`].
//!
//! Work is bounded per call by `streaming.asset_bind_max_per_frame` and
//! `streaming.asset_bind_budget_ms` ([`crate::texture_assets::reconcile_detail`]
//! does the rest each frame), a texture whose upload is in flight is left alone
//! until it is whole (counted as `busy`), and nothing here waits for a cook.

/// How long a texture holds a level that no request has asked for before it
/// is trimmed to the coarser level the requests ask for. The default of
/// `streaming.texture_demand_shrink_delay_ms`, which the policy applies
/// ([`crate::texture_policy`]).
pub const SHRINK_DELAY: std::time::Duration = std::time::Duration::from_millis(
    pulsar_settings::project::streaming::defaults::DEMAND_SHRINK_DELAY_MS,
);

/// How often the textures with a demand are looked at for [`SHRINK_DELAY`]
/// expiring: the timers have no event, so they are polled this often, and only
/// while some texture has a demand.
pub const SCAN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(
    pulsar_settings::project::streaming::defaults::DEMAND_SCAN_INTERVAL_MS,
);

/// The mip level of one texture some view needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandEntry {
    /// The texture's virtual id in the scene's texture store: the low bits of the
    /// handle its material rows hold (`pulsar_scenedb::gpu::texture_entry::handle_id`).
    pub id: u32,
    /// The finest level any view samples, in the texture's own full chain
    /// (0 is the finest).
    pub needed_mip: u8,
}

/// What a [`submit`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DemandReport {
    /// Entries that named a live texture and were taken into account.
    pub applied: usize,
    /// Entries for an id the store no longer holds (released with its asset, or never
    /// allocated).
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
    // Which live textures the frame sampled.
    crate::live_textures::note_sampled(mirror, entries);
    crate::texture_assets::submit_demand(mirror, entries)
}

/// Tell the residency which levels an *extrapolated* feedback view needs: the
/// same shape as [`submit`], measured from a second, low-resolution visibility
/// pass drawn with the camera moved along its velocity. This is the contract
/// the renderer's feedback decode implements for the modes
/// `streaming.texture_demand_prediction = mip_trend_and_view | camera_view`;
/// nothing in the engine calls it yet (the view does not exist), and until a
/// device has been fed once those modes ask for what `mip_trend` asks for.
///
/// Per shared texture the entries merge with the measured demand: the finest
/// level wins, and a level that only a predicted entry asks for is marked
/// *predicted* ([`crate::texture_report::Demanded::predicted`]). A predicted
/// entry is not a sighting (it does not renew the texture's age, so an unseen
/// texture is still found unseen) and it lapses faster than a measured level:
/// after `streaming.texture_demand_predict_lead_ms`, or the shrink delay when
/// that is shorter, of feedback time unless the next frame renews it. Submit it
/// every frame the view is drawn,; it does not advance the feedback clock
/// (the measured [`submit`] or [`delivered`] does). With any other mode it
/// does nothing and returns the empty report.
pub fn submit_predicted(
    mirror: &pulsar_scenedb::gpu::GpuMirrorHandle,
    entries: &[DemandEntry],
) -> DemandReport {
    crate::texture_assets::submit_predicted(mirror, entries)
}

/// What a texture of a scene holds, against what it may hold: what a reader
/// that needs a level before it can go on (an offline bake) waits on, asking
/// for it with [`submit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldTexture {
    /// The finest level in video memory, in the texture's whole chain (0 the
    /// finest); `None` while it holds none.
    pub first_level: Option<u32>,
    /// The finest level the texture's own settings (its group, its component's
    /// size limit) ever let it hold.
    pub finest: u32,
    /// The finest level the project's streaming budget lets it hold now.
    pub allowed: u32,
}

/// The texture `id` ([`DemandEntry::id`]) of `mirror`'s texture store; `None`
/// for one no asset is bound to, which no streaming moves.
pub fn held(mirror: &pulsar_scenedb::gpu::GpuMirrorHandle, id: u32) -> Option<HeldTexture> {
    crate::texture_assets::held_texture(mirror, id)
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
