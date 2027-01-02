//! What the objects of a world show, as triangles for a thread that may wait:
//! a mesh collider is made of them.
//!
//! [`content_triangles`](super::pick::content_triangles) goes through them where
//! it is called. A kind whose geometry is large, or is loaded after its object
//! is there, registers a [`ContentRegistration`] beside its
//! [`PickRegistration`], which hands the geometry out and says while it is
//! still on its way.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::Vec3;
use parking_lot::Mutex;
use pulsar_scene_model::SceneWorldExt;
use pulsar_scenedb::{Entity, World};

use super::pick::PickRegistration;

/// Goes through triangles in their object's local space. It owns what it
/// reads, which may be on the disk.
pub type Triangles = Arc<dyn Fn(&mut dyn FnMut([Vec3; 3])) + Send + Sync>;

/// What an object shows of one kind.
pub enum Content {
    /// It is still loading. What cannot be loaded is not.
    Arriving,
    /// What it shows, which may be nothing.
    There(Vec<Triangles>),
}

/// How a kind hands out the triangles of its objects.
pub struct ContentRegistration {
    /// As [`PickRegistration::origin`].
    pub origin: &'static str,
    /// The [`PickRegistration::name`] of the kind, whose
    /// [`triangles`](PickRegistration::triangles) this stands in for.
    pub name: &'static str,
    pub of: fn(world: &World, object: Entity) -> Content,
}

impl pulsar_plugins::Contribution for ContentRegistration {
    const CATEGORY: &'static str = "render.content";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ContentRegistration);

/// The objects of the cells of a streaming level that are in the world and do
/// not all have their components yet, by cell.
#[derive(Default)]
struct Incomplete(Mutex<HashMap<usize, HashSet<Entity>>>);

/// Not all `objects`, those of `cell`, have their components; `None`: they do,
/// or are gone.
pub(super) fn set_incomplete(world: &World, cell: usize, objects: Option<&[Entity]>) {
    let incomplete = world.extension::<Incomplete>();
    let mut cells = incomplete.0.lock();
    match objects {
        Some(objects) => drop(cells.insert(cell, objects.iter().copied().collect())),
        None => drop(cells.remove(&cell)),
    }
}

/// The level ended.
pub(super) fn clear_incomplete(world: &World) {
    world.extension::<Incomplete>().0.lock().clear();
}

/// Whether `object` came in with a cell of a streaming level that does not have
/// all its components yet.
pub fn is_incomplete(world: &World, object: Entity) -> bool {
    let incomplete = world.extension::<Incomplete>();
    let cells = incomplete.0.lock();
    cells.values().any(|cell| cell.contains(&object))
}

/// Whether something of what `top` and the objects under it show is still on
/// its way. It walks all of them: ask about a few objects, not about a level.
pub fn is_arriving(world: &World, top: Entity) -> bool {
    if is_incomplete(world, top) {
        return true;
    }
    let mut objects = [top].into_iter().chain(world.descendants_of(Some(top)));
    objects.any(|object| is_loading(world, object))
}

/// Whether something of what `object` itself shows is still being loaded.
pub fn is_loading(world: &World, object: Entity) -> bool {
    pulsar_plugins::registered::<ContentRegistration>()
        .any(|kind| matches!((kind.of)(world, object), Content::Arriving))
}

/// Whether `object` itself shows something of a kind with a
/// [`ContentRegistration`], which is there.
pub fn shows_something(world: &World, object: Entity) -> bool {
    pulsar_plugins::registered::<ContentRegistration>()
        .any(|kind| matches!((kind.of)(world, object), Content::There(all) if !all.is_empty()))
}

/// The triangles that `objects` show now, of every kind, to be gone through on
/// another thread. Those of a kind without a [`ContentRegistration`] are copied
/// here.
pub fn triangles_of(world: &World, objects: &HashSet<Entity>) -> Vec<(Entity, Triangles)> {
    let mut found: Vec<(Entity, Triangles)> = Vec::new();
    for kind in pulsar_plugins::registered::<PickRegistration>() {
        let Some(triangles) = kind.triangles else {
            continue;
        };
        let mut handed = pulsar_plugins::registered::<ContentRegistration>();
        if let Some(handed) = handed.find(|it| (it.origin, it.name) == (kind.origin, kind.name)) {
            for &object in objects {
                if let Content::There(all) = (handed.of)(world, object) {
                    found.extend(all.into_iter().map(|triangles| (object, triangles)));
                }
            }
            continue;
        }
        let mut copies: HashMap<Entity, Vec<[Vec3; 3]>> = HashMap::new();
        let is_wanted = |object| objects.contains(&object);
        triangles(world, &is_wanted, &mut |object, triangle| {
            if is_wanted(object) {
                copies.entry(object).or_default().push(triangle);
            }
            true
        });
        found.extend(copies.into_iter().map(|(object, copy)| {
            let all: Triangles = Arc::new(move |visit| copy.iter().for_each(|it| visit(*it)));
            (object, all)
        }));
    }
    // The same objects give the same shape in every run.
    found.sort_by_key(|(object, _)| object.bits());
    found
}
