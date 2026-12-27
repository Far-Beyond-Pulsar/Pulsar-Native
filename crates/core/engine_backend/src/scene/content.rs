//! What an object shows, with everything under it, before it can be seen: how
//! far it goes, and whether it is still loading.
//!
//! For whoever makes something of the content of an object that has just come
//! into the world (a collider of its triangles,
//! [`content_triangles`](super::pick::content_triangles)). It names no kind:
//! a class says how far it reaches ([`super::ClassSpec::streams`]), and the
//! world knows the assets that a component names.

use std::collections::{HashMap, HashSet};

use parking_lot::Mutex;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::handle_ledger::collect_fn_for;
use pulsar_scenedb::{AssetId, AssetState, Entity, World};
use pulsar_world_registry::component_id_for_class;

use super::level_streaming::{Reach, StreamingClassRegistration};
use super::SceneWorldExt;

/// The assets that the content of an object names.
#[derive(Debug, Default)]
pub struct ContentAssets {
    /// One of them is still loading, or not all of them are known
    /// ([`Self::is_arriving`]). One that cannot be loaded is not loading.
    pub is_loading: bool,
    /// The object, or one under it, has not been given its components yet: a
    /// level that is loaded a little at a time gives them to one object after
    /// the other. It shows only a part of itself, and [`content_reach`] says
    /// how far that part goes.
    pub is_arriving: bool,
    /// The objects with one that is loaded; none while it is arriving. Their
    /// components take it in a little after that, so one may show nothing yet.
    pub loaded: Vec<Entity>,
}

/// The objects of a world that wait for their components.
#[derive(Default)]
struct Arriving(Mutex<HashSet<Entity>>);

/// `object` was spawned and is given its components later.
pub(super) fn arrives(world: &World, object: Entity) {
    world.extension::<Arriving>().0.lock().insert(object);
}

/// `objects` have their components, or never get any.
pub(super) fn have_arrived(world: &World, objects: &[Entity]) {
    let arriving = world.extension::<Arriving>();
    let mut arriving = arriving.0.lock();
    for object in objects {
        arriving.remove(object);
    }
}

fn is_arriving(world: &World, top: Entity) -> bool {
    let arriving = world.extension::<Arriving>();
    let arriving = arriving.0.lock();
    !arriving.is_empty() && objects(world, top).any(|object| arriving.contains(&object))
}

/// What `top` and the objects under it still wait for.
pub fn content_assets(world: &World, top: Entity) -> ContentAssets {
    if is_arriving(world, top) {
        return ContentAssets {
            is_loading: true,
            is_arriving: true,
            loaded: Vec::new(),
        };
    }
    let mut assets = ContentAssets::default();
    let mut named = Vec::new();
    for object in objects(world, top) {
        named.clear();
        for (class, instance) in instances(world, object) {
            let Some(component) = component_id_for_class(class) else {
                continue;
            };
            let value = world.get_dyn(instance, component);
            if let (Some(value), Some(collect)) = (value, collect_fn_for(component)) {
                collect(std::ptr::from_ref(value).cast(), &mut named);
            }
        }
        // Other handles are in there too, and name no asset.
        let named = named.iter().map(|handle| AssetId(handle.0));
        let mut is_loaded = false;
        for asset in named.filter(|asset| asset.source().is_some()) {
            match world.asset_state(asset) {
                AssetState::Unresolved | AssetState::Loading => assets.is_loading = true,
                AssetState::Ready => is_loaded = true,
                AssetState::Failed(_) => {}
            }
        }
        if is_loaded {
            assets.loaded.push(object);
        }
    }
    assets
}

/// How far what `top` and the objects under it show goes from `top`, in metres,
/// as their classes say it, loaded or not. `None` when nothing in it says, or
/// something in it does not know.
pub fn content_reach(world: &World, top: Entity) -> Option<f64> {
    let classes = pulsar_plugins::registered::<StreamingClassRegistration>();
    let reaches: HashMap<&str, Reach> = classes
        .filter(|class| !class.in_metres)
        .map(|class| (class.class_name, class.reach))
        .collect();
    let from = world_matrix_of(world, top)?.w_axis.truncate();
    let mut furthest: Option<f64> = None;
    for object in objects(world, top) {
        let matrix = world_matrix_of(world, object)?;
        let away = matrix.w_axis.truncate().distance(from);
        let scale = [matrix.x_axis, matrix.y_axis, matrix.z_axis]
            .map(|axis| axis.truncate().length())
            .into_iter()
            .fold(0.0, f64::max);
        for (class, instance) in instances(world, object) {
            let Some(reach) = reaches.get(class) else {
                continue;
            };
            let value = world.get_dyn(instance, component_id_for_class(class)?)?;
            let reach = reach(value).filter(|reach| reach.is_finite())?;
            let to = away + f64::from(reach) * scale;
            furthest = Some(furthest.unwrap_or(0.0).max(to));
        }
    }
    furthest
}

/// `top`, and every object under it.
fn objects(world: &World, top: Entity) -> impl Iterator<Item = Entity> {
    [top].into_iter().chain(world.descendants_of(Some(top)))
}

/// The enabled components of `object`, with their classes.
fn instances(world: &World, object: Entity) -> impl Iterator<Item = (&str, Entity)> {
    attachments::instances(world, object)
        .into_iter()
        .filter(|instance| attachments::is_enabled(world, *instance))
        .filter_map(|instance| {
            let meta = attachments::meta(world, instance)?;
            Some((meta.class_name.as_str(), instance))
        })
}
