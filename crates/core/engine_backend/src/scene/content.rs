//! What an object shows, with everything under it, before it can be seen: how
//! far it goes, and whether it is still loading.
//!
//! For whoever makes something of the content of an object that has just come
//! into the world (a collider of its triangles,
//! [`content_triangles`](super::pick::content_triangles)). It names no kind:
//! a class says how far it reaches ([`super::ClassSpec::streams`]), and the
//! world knows the assets that a component names.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scene_model::{attachments, ComponentInstance};
use pulsar_scenedb::handle_ledger::collect_fn_for;
use pulsar_scenedb::{AssetId, AssetState, Entity, World};
use pulsar_world_registry::component_id_for_class;
use pulsar_world_registry::instances::{decode_record, instance_record};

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
    /// The objects with one that is loaded; none while [`Self::is_loading`].
    /// Their components take it in a little after that, so one may show nothing
    /// yet, and one that shows no triangles is here too.
    pub loaded: Vec<Entity>,
}

/// The objects of a world that wait for their components.
#[derive(Default)]
struct Arriving(Mutex<HashSet<Entity>>);

/// On an object that a cell of a level brought: its [`content_reach`] as the
/// split of the level found it.
struct KnownReach(f64);

/// `object` was spawned and is given its components later. `reach` is its
/// [`content_reach`] where the level's split knows it.
pub(super) fn arrives(world: &mut World, object: Entity, reach: Option<f64>) {
    world.extension::<Arriving>().0.lock().insert(object);
    if let Some(reach) = reach {
        world.insert(object, KnownReach(reach));
    }
}

/// `objects` have their components, or never get any.
pub(super) fn have_arrived(world: &World, objects: &[Entity]) {
    let arriving = world.extension::<Arriving>();
    let mut arriving = arriving.0.lock();
    for object in objects {
        arriving.remove(object);
    }
}

/// Forget the objects that a level took with it when it ended while they waited.
/// Goes through all that wait: once for a level or a cell, not for each object.
pub(super) fn forget_dead(world: &World) {
    let arriving = world.extension::<Arriving>();
    let mut arriving = arriving.0.lock();
    arriving.retain(|object| world.is_alive(*object));
}

fn is_arriving(world: &World, top: Entity) -> bool {
    let arriving = world.extension::<Arriving>();
    let arriving = arriving.0.lock();
    !arriving.is_empty() && objects(world, top).any(|object| arriving.contains(&object))
}

/// What `top` and the objects under it still wait for. Walks everything under
/// `top`: not for each object in each frame.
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
                AssetState::Unresolved | AssetState::Loading => {
                    return ContentAssets {
                        is_loading: true,
                        ..ContentAssets::default()
                    };
                }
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

/// How far the content of an object goes ([`content_reach`]), once that is known.
#[derive(Clone, Debug)]
pub struct ContentReach(Arc<OnceLock<Option<f64>>>);

impl ContentReach {
    fn known(reach: Option<f64>) -> Self {
        Self(Arc::new(OnceLock::from(reach)))
    }

    /// `None` while it is being found out. Else the metres from the object, and
    /// `Some(None)` when nothing in it says, or something in it does not know.
    pub fn get(&self) -> Option<Option<f64>> {
        self.0.get().copied()
    }
}

/// A component that says how far it reaches, without its world.
struct Reaching {
    record: ComponentInstance,
    reach: Reach,
    /// How far its object is from the top, and how much larger it is shown.
    away: f64,
    scale: f64,
}

/// The [`content_reach`] of an object that a cell of a level brought, as the split
/// of the level found it: it is there before the components are.
pub fn known_reach(world: &World, top: Entity) -> Option<f64> {
    world.get::<KnownReach>(top).map(|known| known.0)
}

/// How far what `top` and the objects under it show goes from `top`, as their
/// classes say it, loaded or not. Lights count too, so it may be much further
/// than anything solid.
///
/// Of an object that a cell of a level brought, whose collider is made of what
/// it shows, the level's split knows it. What play did to the object since is
/// not in that. For any other a class may have to read a file, so a worker asks
/// it. This still walks everything under `top`: ask once and keep the answer.
pub fn content_reach(world: &World, top: Entity) -> ContentReach {
    if let Some(known) = known_reach(world, top) {
        return ContentReach::known(Some(known));
    }
    let Some(reaching) = what_reaches(world, top) else {
        return ContentReach::known(None);
    };
    if reaching.is_empty() {
        return ContentReach::known(None);
    }
    let reach = ContentReach(Arc::default());
    let answer = reach.clone();
    editor_task_queue::pools::spawn_background(move || {
        // A class that panics does not know, and does not end the pool's process.
        let ask = std::panic::AssertUnwindSafe(|| furthest(&reaching));
        let _ = answer
            .0
            .set(std::panic::catch_unwind(ask).unwrap_or_default());
    });
    reach
}

/// The components under `top` that say how far they reach; `None` where an object
/// is nowhere or a component has no record.
fn what_reaches(world: &World, top: Entity) -> Option<Vec<Reaching>> {
    let classes = pulsar_plugins::registered::<StreamingClassRegistration>();
    let reaches: HashMap<&str, Reach> = classes
        .filter(|class| !class.in_metres)
        .map(|class| (class.class_name, class.reach))
        .collect();
    let from = world_matrix_of(world, top)?.w_axis.truncate();
    let mut reaching = Vec::new();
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
            reaching.push(Reaching {
                record: instance_record(world, instance, None)?,
                reach: *reach,
                away,
                scale,
            });
        }
    }
    Some(reaching)
}

/// Asks each class, which may wait for the disk.
fn furthest(reaching: &[Reaching]) -> Option<f64> {
    let mut furthest: f64 = 0.0;
    for of in reaching {
        let value = decode_record(&of.record).ok()??;
        let reach = (of.reach)(value.as_ref()).filter(|reach| reach.is_finite())?;
        furthest = furthest.max(of.away + f64::from(reach) * of.scale);
    }
    Some(furthest)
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
