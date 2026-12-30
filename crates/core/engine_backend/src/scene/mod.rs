//! The engine's scene: a `pulsar_scenedb::SceneDb` used directly.
//!
//! There is no store or facade around it. Objects are entities carrying the
//! plain components in [`components`]; [`world_ext`] adds stateless helpers
//! (identity lookup, hierarchy, selection) that are derived from those
//! components on demand. The editor, the renderer and the play-mode runtime
//! all share one [`SharedScene`].

// Persistent texture/material/sectioned-mesh/object resource components.

// Play-mode level bootstrap -- hydrates a `.level` file
// into SceneDb instead of pulsar_scene::SceneLoader's direct
// Helio Scene writes.
/// The geometry of a file a component names.
pub mod asset_geometry;
mod level_part;
pub mod level_view;
mod load_budget;
/// Taking the shared scene's lock where the profiler can see it.
pub mod lock;
pub mod runtime_level;
use lock::SceneLockExt as _;

/// Placed class instances follow class edits in every world (SceneDB#84).
pub mod classes;

// What a level may hold only one of (one sky), checked by editors
// before an edit and repaired on load.
pub mod level_rules;
// Which objects of a level are in the world, by distance.
pub mod level_streaming;

// World/Entity-backed scene store -- the live
// authoritative store. See `world_store`'s own doc for the full picture.

// Script object model bridge -- `SceneDb` as
// the StableId⇄Entity resolver + duplicate-instance store the script-facing
// handles route through. Impls only; no new storage.
pub mod script_ref_bridge;
pub use script_ref_bridge::{entity_with_stable_id, first_entity_named};

pub mod asset_event_sources;
pub mod component_events;
// Changes to the drawn view, registered by plugins.
pub mod view_modifier;
// A plugin's component classes, registered from its root's build.
pub mod class_spec;
pub mod construct_pump;
#[cfg(feature = "render")]
pub use class_spec::ClassRows;
pub use class_spec::{is_one_servers, ClassSpec, ComponentsBuilder, OneServerClassRegistration};
pub use construct_pump::EditorConstructPump;
pub mod game_hooks;
pub mod pick;
pub use asset_event_sources::{
    asset_slots, component_events, component_events_with, node_title, AssetEventSource,
    AssetEvents, AssetKey, AssetPathSlot, AssetSlot, AssetUse, CacheStats, ComponentData, Declared,
    EventCache, SourceCx,
};
pub use component_events::{
    CatalogCall, CatalogEvent, ComponentEventCatalog, EventFamily, EventView, FamilyOption,
    FamilyParam, ParamKind, ParamValues, ResolvedFamily, ResolvedOutput,
};
#[cfg(feature = "render")]
// Shared SceneDb <-> helio::Renderer seam: GPU mirror attach
// and Helio's scene join over the authored rows.
pub mod helio_bridge;
pub mod sublevel_display;
#[cfg(feature = "render")]
pub mod sublevels;
// Textures loaded again because the size their groups ask for changed.
#[cfg(feature = "render")]
pub mod texture_resize;
pub mod tool_handle;
// Relinking components when the file index changes what carries an asset id.
pub mod asset_links;
// The host half of GPU texture-demand feedback (read back, decode, submit).
#[cfg(feature = "render")]
pub mod texture_demand_feedback;

#[cfg(feature = "render")]
pub use helio_bridge::{
    ensure_gpu_mirror, environment_join, first_fixed_in_group, hierarchy_resolve,
    hierarchy_resolve_keys, install_derived_cache, object_join_context, respond_to_low_memory,
    row_join_keys, scene_join, ObjectJoinContext, ObjectJoinRegistration, SceneRowsRegistration,
    SpaceProducer, SpaceProducerRegistration, SpaceSync, SpaceTable, NO_OWNER_BOUNDS,
};
#[cfg(feature = "render")]
pub mod post_baseline;
#[cfg(feature = "render")]
pub use post_baseline::PostBaseline;

/// Hook a `World` up to the SceneDB Inspector (CPU + GPU live view). Inert
/// unless this process was launched by `scenedb_inspector`; safe to call for
/// every replacement world (undo/redo, level load).
#[cfg(feature = "scenedb-inspector")]
pub fn install_scenedb_inspector(world: &mut pulsar_scenedb::World) -> bool {
    scenedb_inspector_agent::install_world(world)
}

#[cfg(not(feature = "scenedb-inspector"))]
pub fn install_scenedb_inspector(_world: &mut pulsar_scenedb::World) -> bool {
    false
}
pub use level_part::LevelPart;

/// Which scene camera a view looks through. It travels with the frame's
/// camera to the renderer: a change of it is a camera cut, and what is on
/// `object` (its lens, its post-process) is the view's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraIdentity {
    /// The object the camera is on.
    pub object: pulsar_scenedb::Entity,
    /// The camera component instance; `None` for an object that is the
    /// camera by itself (`ObjectType::Camera`).
    pub component: Option<pulsar_scenedb::Entity>,
}

impl CameraIdentity {
    /// The identity as `helio::Camera::identity` carries it.
    pub fn bits(self) -> [u64; 2] {
        [
            self.object.bits(),
            self.component
                .map_or(u64::MAX, pulsar_scenedb::Entity::bits),
        ]
    }
}
pub use pulsar_scene_model::{
    attachments, components, frames, hierarchy_transform, instance, level_instances, partitions,
    pivots, shown, world_ext, ComponentAttachments, ComponentInstance, EditorObjectId, Name,
    ObjectId, ObjectType, Parent, RemoteSelected, RenderProps, SceneError, SceneWorldExt, Selected,
    SiblingIndex, SpawnObject, StableId, Transform, TransformValue, ViewOverride, Visibility,
};
pub use pulsar_scene_model::{HandleSet, InstanceHandle, InstanceSelection, Transient};
pub use runtime_level::{
    EditorCamera, HydrationProgress, LevelExtras, LevelHydration, PreparedLevelFile, RuntimeLevel,
    RuntimeLevelError,
};

/// The scene is a `pulsar_scenedb::SceneDb` shared between the editor UI, the
/// renderer and the play-mode runtime. This alias only names the sharing.
pub type SharedScene = std::sync::Arc<parking_lot::RwLock<pulsar_scenedb::SceneDb>>;

/// A fresh scene whose world counts its writes, so `World::revision` tells any
/// reader whether it changed since it last looked. Nothing is kept of the
/// writes themselves: who needs to know what changed reads the change journals
/// with a cursor of its own.
pub fn new_scene() -> pulsar_scenedb::SceneDb {
    let mut scene = pulsar_scenedb::SceneDb::new();
    scene
        .world
        .attach_change_tracker(pulsar_scenedb::SharedChangeTracker::counting());
    scene.world.set_asset_priority(Some(asset_priority));
    scene
}

/// How long a level load waits for its assets before showing the level with
/// the rest still loading.
pub const LEVEL_ASSET_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Load the assets a just-hydrated level references (its meshes) before it
/// is shown, so the first frame is complete (SceneDB#84). The loads run in
/// parallel on SceneDB's workers; anything still loading after
/// [`LEVEL_ASSET_WAIT`] finishes through the renderer's per-frame pump.
pub fn resolve_level_assets(world: &mut pulsar_scenedb::World) {
    profiling::profile_scope!("scene::resolve_level_assets");
    load_budget::follow();
    if !world.resolve_assets_blocking(LEVEL_ASSET_WAIT) {
        tracing::warn!(
            "Level assets still loading after {:?}; they appear as they finish",
            LEVEL_ASSET_WAIT
        );
    }
}

/// Advance what plugins added to the scene (a voxel terrain's solids) one
/// step: what a renderer does before it draws, and what a host that does not
/// draw on the thread that ticks does itself. The GPU mirror is not flushed
/// here (the renderer's upload does that, under a shared lock).
pub fn step_subsystems(scene: &mut pulsar_scenedb::SceneDb) {
    pulsar_world_registry::install_scene_subsystems(scene);
    scene.simulate();
}

/// Advance asset loading in the shared scene within a frame's budget: start
/// the nearest loads, apply and bind the finished ones, and leave the rest for
/// the next frame (`pending` in the report says how much). Takes the scene's
/// write lock only when there is work. Called once per frame before the GPU
/// upload by every render loop (the editor viewport's, and the game's
/// windowed and embedded ones), and at the end of every game tick, which
/// also covers headless runs. See [`frame_asset_budget`].
///
/// Components are relinked here first when asset links changed
/// ([`asset_links`]), so what they now name loads in the same call.
pub fn pump_assets(shared: &SharedScene) -> pulsar_scenedb::AssetPumpReport {
    load_budget::follow();
    if asset_links::take_change(shared) {
        game_hooks::relink_assets(&mut shared.write_traced().world);
    }
    // A texture loaded at a size its groups no longer ask for is loaded
    // again (`texture_resize`): that makes the asset work below.
    #[cfg(feature = "render")]
    let resized = texture_resize::pending(shared);
    #[cfg(not(feature = "render"))]
    let resized = false;
    {
        let scene = shared.read_traced();
        // A change of the texture detail bias (`streaming.texture_vram_budget_mb`)
        // creates no asset work by itself: queue the textures already bound at the
        // old bias for a staged upload at the new one, which makes work for the
        // pump below. Free when nothing is stale.
        #[cfg(feature = "render")]
        if let Some(mirror) = scene.world.gpu_mirror() {
            helio_component::texture_assets::reconcile_detail(mirror);
        }
        if !resized && !scene.world.asset_work_pending() {
            return pulsar_scenedb::AssetPumpReport::default();
        }
    }
    profiling::profile_scope!("scene::pump_assets");
    let budget = frame_asset_budget();
    let mut scene = shared.write_traced();
    #[cfg(feature = "render")]
    if resized {
        texture_resize::reload(shared, &mut scene.world, budget.max_assets);
    }
    let report = scene.world.pump_assets_within(budget);
    {
        let pumped = scene.world.extension::<Pumped>();
        let mut pumped = pumped.0.lock();
        *pumped = (pumped.0 + 1, report.pending);
    }
    // The copy of finished textures to the GPU, a few rows a frame
    // (`streaming.texture_upload_budget_kb` / `_ms`), nearest the viewer first.
    #[cfg(feature = "render")]
    scene.world.advance_texture_uploads(frame_upload_budget());
    if report.pending == 0 {
        note_load_peak();
    }
    report
}

/// What [`pump_assets`] did in a world so far, for who waits for its assets and
/// is not who pumps them.
#[derive(Default)]
struct Pumped(parking_lot::Mutex<(u64, usize)>);

/// How often [`pump_assets`] found work in `world`, and how many assets it left
/// for later the last time.
pub fn asset_pumps(world: &pulsar_scenedb::World) -> (u64, usize) {
    *world.extension::<Pumped>().0.lock()
}

/// Whether [`pump_assets`] has more to do before the scene shows everything as
/// it should: asset work, or a texture that arrived coarse and still grows. A
/// loop that waits for a level ends on this.
pub fn assets_settling(shared: &SharedScene) -> bool {
    let scene = shared.read_traced();
    #[cfg(feature = "render")]
    if textures_settling(&scene) {
        return true;
    }
    scene.world.asset_work_pending()
}

/// Whether textures `scene` shows still wait to change their detail.
#[cfg(feature = "render")]
pub fn textures_settling(scene: &pulsar_scenedb::SceneDb) -> bool {
    scene
        .world
        .gpu_mirror()
        .is_some_and(helio_component::texture_assets::detail_pending)
}

/// Assets settled: logs the most the loads in flight took, once per new height.
fn note_load_peak() {
    static TOLD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let used = pulsar_scenedb::load_budget_use();
    if used.peak > TOLD.fetch_max(used.peak, std::sync::atomic::Ordering::Relaxed) {
        tracing::info!(
            peak_mib = used.peak >> 20,
            budget_mib = used.limit >> 20,
            "Assets loaded; the loads in flight took at most this much memory"
        );
    }
}

/// What one frame may write of staged textures: project settings
/// `streaming.texture_upload_budget_kb` (default 4096) and
/// `streaming.texture_upload_budget_ms` (default 1); 0 lifts that limit. A
/// block-compressed 4096 x 4096 texture is 21 MB: it takes a few frames, and
/// the frame it would have stalled stays flat.
#[cfg(feature = "render")]
pub fn frame_upload_budget() -> pulsar_scenedb::gpu::UploadBudget {
    // The cached policy, not the settings database: this runs every frame with
    // asset work.
    let policy = helio_component::texture_policy::current();
    let (kb, ms) = (
        policy.texture_upload_budget_kb,
        policy.texture_upload_budget_ms,
    );
    pulsar_scenedb::gpu::UploadBudget {
        bytes: if kb == 0 {
            usize::MAX
        } else {
            kb as usize * 1024
        },
        time: (ms > 0).then(|| std::time::Duration::from_millis(ms)),
    }
}

/// How far the viewer moves, in metres, before a scene with no asset work is
/// told: a streaming level ([`level_streaming`]) follows it then too.
const VIEWER_NOTICE: f64 = 1.0;

/// Whether the scene needs to hear that the viewer is at `eye`: always while
/// asset work waits for it, else once it moved [`VIEWER_NOTICE`]. A viewer that
/// stands still in a settled scene never takes the write lock.
fn viewer_is_news(scene: &SharedScene, eye: [f64; 3]) -> bool {
    let store = scene.read_traced();
    let was = store.world.asset_focus();
    store.world.asset_work_pending()
        || [0, 1, 2]
            .iter()
            .any(|&axis| (eye[axis] - was[axis]).abs() > VIEWER_NOTICE)
}

/// Tell the scene where the viewer is, so loads start nearest first
/// (`new_scene` installs the ranking) and a streaming level follows it. Free
/// while nothing waits for assets and the viewer stands still.
pub fn set_asset_focus(scene: &SharedScene, eye: [f64; 3]) {
    if viewer_is_news(scene, eye) {
        scene.write_traced().world.set_asset_focus(eye);
    }
}

/// Tell the scene where the viewer is and which way it looks, so loads and
/// texture uploads start with what is in view, nearest first ([`asset_priority`]).
/// Free as [`set_asset_focus`] is.
pub fn set_asset_view(scene: &SharedScene, view: pulsar_scenedb::AssetViewer) {
    if viewer_is_news(scene, view.eye) {
        scene.write_traced().world.set_asset_viewer(view);
    }
}

/// What one frame may spend in [`pump_assets`]: project settings
/// `streaming.asset_bind_budget_ms` (default 2) and
/// `streaming.asset_bind_max_per_frame` (default 8); 0 lifts that limit.
pub fn frame_asset_budget() -> pulsar_scenedb::AssetBudget {
    let policy = helio_component::texture_policy::current();
    let (ms, max) = (policy.asset_bind_budget_ms, policy.asset_bind_max_per_frame);
    pulsar_scenedb::AssetBudget {
        max_assets: if max == 0 { usize::MAX } else { max as usize },
        time: (ms > 0).then(|| std::time::Duration::from_millis(ms)),
    }
}

/// How soon an entity's assets are wanted (lower is sooner): its distance from
/// the viewer ([`pulsar_scenedb::World::asset_focus`]), stretched the further it
/// lies outside the cone that holds the view frustum
/// ([`pulsar_scenedb::World::asset_viewer`], when the host says which way it
/// looks): what is in view loads and uploads before what is beside or behind
/// the viewer, and a nearer thing beats a further one in either group. The
/// distance is divided by the object's scale here and by the asset's own extent
/// in SceneDB ([`pulsar_scenedb::register_asset_extent`], where its kind knows
/// it), so what is large on screen comes first. Parent-relative transforms rank by their local position, which is
/// the nearest guess before a world transform exists.
fn asset_priority(world: &pulsar_scenedb::World, entity: pulsar_scenedb::Entity) -> Option<f32> {
    let pulsar_scene_model::TransformValue {
        position, scale, ..
    } = world.get::<pulsar_scene_model::Transform>(entity)?.load();
    let focus = world.asset_focus();
    let delta = [0, 1, 2].map(|axis| position[axis] - focus[axis]);
    let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    let outside = world
        .asset_viewer()
        .map_or(0.0, |view| outside_view(&view, delta, distance));
    let size = scale.iter().fold(0.0f32, |most, side| most.max(side.abs()));
    let ranked = distance * (1.0 + OUTSIDE_VIEW_STRETCH * f64::from(outside));
    Some((ranked / f64::from(size.max(1.0e-3))) as f32)
}

/// How much further a thing is ranked behind the view: at most this many
/// times its distance more (directly behind the viewer).
const OUTSIDE_VIEW_STRETCH: f64 = 3.0;

/// How far outside the view cone the direction `delta` points, 0 inside it and
/// up to 1 straight behind the viewer.
fn outside_view(view: &pulsar_scenedb::AssetViewer, delta: [f64; 3], distance: f64) -> f32 {
    if distance < 1.0e-6 {
        return 0.0;
    }
    let cos = (delta[0] * f64::from(view.forward[0])
        + delta[1] * f64::from(view.forward[1])
        + delta[2] * f64::from(view.forward[2]))
        / distance;
    let angle = cos.clamp(-1.0, 1.0).acos();
    let half = f64::from(view.tan_half_fov[0].hypot(view.tan_half_fov[1])).atan();
    if !half.is_finite() || angle <= half {
        return 0.0;
    }
    (((angle - half) / (std::f64::consts::PI - half).max(1.0e-6)) as f32).clamp(0.0, 1.0)
}

/// Apply one asset update to `world` (SceneDB#84): a changed file reloads
/// the world assets it is or feeds, as each asset kind's owner maps it
/// (`helio_component::AssetReloadRegistration`: a mesh file its mesh, an
/// image its texture and every material graph sampling it, a material
/// document its material), and the world rebinds every component showing
/// them when the new data arrives. A class (Blueprint) update rebuilds every
/// placed instance of the class from its new definition, keeping each
/// instance's overrides (see [`classes`]). Returns how many assets were
/// queued plus how many entities were rebuilt.
pub fn reload_updated_asset(
    world: &mut pulsar_scenedb::World,
    event: &pulsar_events::AssetUpdated,
) -> usize {
    match (&event.kind, event.path.as_deref()) {
        (pulsar_events::AssetKind::Blueprint, _) => {
            classes::reload_class_instances(world, event).len()
        }
        (kind, Some(path)) => {
            let reloaded: usize = helio_component::asset_sources_for_file(kind, path)
                .iter()
                .map(|source| world.asset_source_changed(source))
                .sum();
            // what depends on the file without being the asset it loads
            // (a running animation graph's sequences)
            reloaded + game_hooks::notify_asset_changed(world, path)
        }
        _ => 0,
    }
}

/// Keep `scene` current with updated assets for as long as the returned
/// subscription lives: each [`AssetUpdated`](pulsar_events::AssetUpdated)
/// on the host bus goes through [`reload_updated_asset`]. Whoever creates a
/// world holds one for it (the editor for its level, a game loop for the
/// world it builds), so a re-import reaches every world, headless ones
/// included, without the editor. Holds the scene weakly.
pub fn subscribe_asset_reloads(scene: &SharedScene) -> pulsar_events::AssetSubscription {
    let scene = std::sync::Arc::downgrade(scene);
    pulsar_events::subscribe_asset_updates(None, move |event| {
        let Some(scene) = scene.upgrade() else {
            return;
        };
        let queued = reload_updated_asset(&mut scene.write_traced().world, event);
        if queued > 0 {
            tracing::info!(kind = ?event.kind, path = ?event.path, "Reloading an updated asset");
        }
    })
}

// ─── Gizmo state ─────────────────────────────────────────────────────────────

/// Gizmo state for the level editor
#[derive(Clone, Debug, PartialEq)]
pub struct GizmoState {
    pub gizmo_type: GizmoType,
    pub highlighted_axis: Option<GizmoAxis>,
    pub scale_factor: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GizmoType {
    None,
    Translate,
    Rotate,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GizmoAxis {
    X,
    Y,
    Z,
}

impl Default for GizmoState {
    fn default() -> Self {
        Self {
            gizmo_type: GizmoType::None,
            highlighted_axis: None,
            scale_factor: 1.0,
        }
    }
}

#[cfg(test)]
mod revision_tests {
    use pulsar_scene_model::components::Visibility;

    /// Every kind of write counts, and nothing of it is kept.
    #[test]
    fn a_scene_counts_its_writes_and_keeps_none() {
        let mut scene = super::new_scene();
        let world = &mut scene.world;
        let mut last = world.revision();
        let mut counted = |world: &pulsar_scenedb::World, what: &str| {
            let now = world.revision();
            assert_ne!(now, last, "{what}");
            last = now;
        };
        let entity = world.spawn();
        counted(world, "spawn");
        world.insert(entity, Visibility::default());
        counted(world, "insert");
        *world.get_mut::<Visibility>(entity).unwrap() = Visibility::default();
        counted(world, "write");
        world.remove::<Visibility>(entity);
        counted(world, "remove");
        world.despawn(entity);
        counted(world, "despawn");

        let tracker = world.change_tracker().expect("attached").clone();
        let kept = tracker.drain_with_world(world);
        assert!(
            kept.spawned.is_empty()
                && kept.despawned.is_empty()
                && kept.component_deltas.is_empty()
                && tracker.drain_component_removals().is_empty()
        );
    }
}

#[cfg(test)]
mod asset_pump_tests {
    use super::*;

    #[test]
    fn assets_rank_by_distance_from_the_viewer() {
        let mut scene = new_scene();
        let world = &mut scene.world;
        let near = world.spawn();
        let far = world.spawn();
        let at = |x: f64| {
            pulsar_scene_model::Transform::new(pulsar_scene_model::TransformValue {
                position: [x, 0.0, 0.0],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            })
        };
        world.insert(near, at(3.0));
        world.insert(far, at(300.0));
        world.set_asset_focus([0.0; 3]);
        assert_eq!(asset_priority(world, near), Some(3.0));
        assert_eq!(asset_priority(world, far), Some(300.0));
        world.set_asset_focus([300.0, 0.0, 0.0]);
        assert_eq!(asset_priority(world, far), Some(0.0));
        let bare = world.spawn();
        assert_eq!(asset_priority(world, bare), None, "no transform, no rank");
    }

    #[test]
    fn what_is_in_view_ranks_before_what_is_behind_the_viewer() {
        let mut scene = new_scene();
        let world = &mut scene.world;
        let at = |x: f64, z: f64| {
            pulsar_scene_model::Transform::new(pulsar_scene_model::TransformValue {
                position: [x, 0.0, z],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            })
        };
        let ahead_far = world.spawn();
        let behind_near = world.spawn();
        let beside = world.spawn();
        world.insert(ahead_far, at(0.0, -90.0));
        world.insert(behind_near, at(0.0, 40.0));
        world.insert(beside, at(40.0, 0.0));
        // Looking down -Z with a 90 degree vertical field of view at 16:9.
        world.set_asset_viewer(pulsar_scenedb::AssetViewer {
            eye: [0.0; 3],
            forward: [0.0, 0.0, -1.0],
            tan_half_fov: [16.0 / 9.0, 1.0],
        });
        let rank = |entity| asset_priority(world, entity).unwrap();
        assert_eq!(rank(ahead_far), 90.0, "in view: the distance");
        assert!(
            rank(ahead_far) < rank(behind_near),
            "90 m ahead beats 40 m behind: {} vs {}",
            rank(ahead_far),
            rank(behind_near)
        );
        assert!(
            rank(behind_near) > 40.0 * 3.5,
            "straight behind is ranked at nearly 4x"
        );
        // 40 m to the side is outside the cone (its half angle is 63 degrees,
        // the side is at 90): ranked between in view and behind.
        assert!(rank(beside) > 40.0 && rank(beside) < rank(behind_near));
        // A host that only says where the viewer is gets the distance alone.
        world.set_asset_focus([0.0; 3]);
        assert_eq!(asset_priority(world, behind_near), Some(40.0));
        assert_eq!(asset_priority(world, beside), Some(40.0));
    }
}
