//! Finding what changed in the world without being told: the scene's change
//! journals, read by the net thread.
//!
//! Every edit the editor makes through a command is *recorded* (it names what
//! it touched). Everything else (a property field, a tool, a gizmo drag) just
//! writes components. This watches the journals of the components that make
//! up a scene object, and of every registered component class, and says
//! which objects changed and in which way. Its cost is one comparison of the
//! world's revision when nothing changed, and O(changes) when something did:
//! no scan of the scene and no copy of it.
//!
//! The net thread's own writes must not be read back as local edits: the
//! adapter's backend wraps each of its world writes in [`Watch::collect`]
//! (take what the others wrote so far) and [`Watch::discard`] (skip what this
//! write caused), both under the same write lock.

use std::collections::{BTreeSet, HashMap};

use crate::scene_edit::objects;
use engine_backend::scene::{attachments as attach, SceneWorldExt as _};
use pulsar_scene_model::{
    Name, Parent, RenderProps, SiblingIndex, StableId, Transform, TransformValue, Visibility,
};
use pulsar_scenedb::{
    ChangeCursor, ChangeRead, ComponentChange, ComponentChangeKind, Entity, World,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Transform,
    Name,
    Visibility,
    Props,
    Parent,
    Order,
    Id,
    Meta,
    Class,
}

/// What changed about one object.
#[derive(Default, Debug, Clone)]
pub struct Dirty {
    pub transform: bool,
    pub name: bool,
    pub visibility: bool,
    pub props: bool,
    pub parent: bool,
    /// Its place among its siblings changed.
    pub order: bool,
    pub created: bool,
    /// Instances (by instance id) whose data changed.
    pub data: BTreeSet<String>,
    pub added: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    /// When it last changed, microseconds on the session clock.
    pub last_us: u64,
}

impl Dirty {
    /// Something other than the transform changed.
    pub fn other(&self) -> bool {
        self.name
            || self.visibility
            || self.props
            || self.parent
            || self.order
            || self.created
            || !self.data.is_empty()
            || !self.added.is_empty()
            || !self.removed.is_empty()
    }
}

pub struct Watch {
    cursors: Vec<(Kind, Option<String>, ChangeCursor)>,
    rev: u64,
    primed: bool,
    ids: HashMap<Entity, String>,
    inst: HashMap<Entity, (String, String)>,
    pub dirty: HashMap<String, Dirty>,
    /// Objects removed from the world, by id.
    pub removed: Vec<String>,
    /// What the last shared value of each changed component instance was, to
    /// send a change as the elements that differ.
    pub data: DataCache,
    scratch: Vec<ComponentChange>,
    /// Journals that overflowed: the next read rebuilt the maps.
    pub overflows: u64,
    /// The session clock as of this step (microseconds), for `last_us`.
    pub now_us: u64,
    /// Transforms the net thread wrote under a read lock, not to be read back
    /// as local edits. Others write beside it then, so [`Watch::discard`]
    /// would swallow theirs.
    echo: HashMap<Entity, TransformValue>,
}

impl Default for Watch {
    fn default() -> Self {
        Watch {
            cursors: Vec::new(),
            rev: 0,
            primed: false,
            ids: HashMap::new(),
            inst: HashMap::new(),
            dirty: HashMap::new(),
            removed: Vec::new(),
            data: DataCache::default(),
            scratch: Vec::new(),
            overflows: 0,
            now_us: 0,
            echo: HashMap::new(),
        }
    }
}

fn instance_key(world: &World, e: Entity) -> Option<(String, String)> {
    let owner = attach::owner_of(world, e)?;
    let oid = world.stable_id_of(owner)?.to_string();
    let meta = attach::meta(world, e)?;
    Some((oid, meta.id.to_string()))
}

impl Watch {
    /// Open the cursors and learn the ids that exist now (one pass, once).
    pub fn prime(&mut self, world: &World) {
        profiling::profile_scope!("collab::watch::prime");
        self.cursors.clear();
        // Coalesced cursors: this only asks "did it change", so one record per entity per
        // read is enough, and writers through SceneDB's shared access (`SharedView::write`)
        // then cost a dirty bit, not a journal record each.
        self.cursors.push((
            Kind::Transform,
            None,
            world.open_change_cursor_coalesced::<Transform>(),
        ));
        self.cursors.push((
            Kind::Name,
            None,
            world.open_change_cursor_coalesced::<Name>(),
        ));
        self.cursors.push((
            Kind::Visibility,
            None,
            world.open_change_cursor_coalesced::<Visibility>(),
        ));
        self.cursors.push((
            Kind::Props,
            None,
            world.open_change_cursor_coalesced::<RenderProps>(),
        ));
        self.cursors.push((
            Kind::Parent,
            None,
            world.open_change_cursor_coalesced::<Parent>(),
        ));
        self.cursors.push((
            Kind::Order,
            None,
            world.open_change_cursor_coalesced::<SiblingIndex>(),
        ));
        self.cursors
            .push((Kind::Id, None, world.open_change_cursor::<StableId>()));
        self.cursors.push((
            Kind::Meta,
            None,
            world.open_change_cursor::<attach::ComponentMeta>(),
        ));
        for class in pulsar_world_registry::registered_world_component_classes() {
            if let Some(cid) = pulsar_world_registry::component_id_for_class(class) {
                self.cursors.push((
                    Kind::Class,
                    Some(class.to_string()),
                    world.open_change_cursor_id(cid),
                ));
            }
        }
        self.ids.clear();
        self.inst.clear();
        self.echo.clear();
        for (e, id) in world.query::<&StableId>() {
            self.ids.insert(e, id.0.clone());
        }
        for (e, _) in world.query::<&attach::ComponentMeta>() {
            if let Some(k) = instance_key(world, e) {
                self.inst.insert(e, k);
            }
        }
        self.rev = world.revision();
        self.primed = true;
    }

    pub fn is_primed(&self) -> bool {
        self.primed
    }

    /// The world's revision when last read.
    pub fn revision(&self) -> u64 {
        self.rev
    }

    /// Read what changed since the last read into [`Self::dirty`]. Free when
    /// the world's revision did not move.
    pub fn collect(&mut self, world: &World, now_us: u64) {
        if !self.primed {
            self.prime(world);
            return;
        }
        let rev = world.revision();
        if rev == self.rev {
            return;
        }
        profiling::profile_scope!("collab::watch::collect");
        self.rev = rev;
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut overflow = false;
        // Instances and ids first, so the data changes find their owners.
        let order = [
            Kind::Id,
            Kind::Meta,
            Kind::Parent,
            Kind::Order,
            Kind::Name,
            Kind::Visibility,
            Kind::Props,
            Kind::Transform,
            Kind::Class,
        ];
        for kind in order {
            for i in 0..self.cursors.len() {
                if self.cursors[i].0 != kind {
                    continue;
                }
                scratch.clear();
                let mut cursor = self.cursors[i].2;
                let read = world.read_changes(&mut cursor, &mut scratch);
                self.cursors[i].2 = cursor;
                if read == ChangeRead::Overflowed {
                    overflow = true;
                    continue;
                }
                for k in 0..scratch.len() {
                    let ch = scratch[k];
                    self.apply(world, kind, ch, now_us);
                }
            }
        }
        self.scratch = scratch;
        if overflow {
            // Too much changed to follow: forget the maps and start from the world.
            self.overflows += 1;
            let dirty = std::mem::take(&mut self.dirty);
            self.prime(world);
            self.dirty = dirty;
        }
    }

    fn apply(&mut self, world: &World, kind: Kind, ch: ComponentChange, now_us: u64) {
        match kind {
            Kind::Id => match ch.kind {
                ComponentChangeKind::Inserted => {
                    if let Some(id) = world.stable_id_of(ch.entity) {
                        let id = id.to_string();
                        self.ids.insert(ch.entity, id.clone());
                        let d = self.dirty.entry(id).or_default();
                        d.created = true;
                        d.last_us = now_us;
                    }
                }
                ComponentChangeKind::Removed => {
                    if let Some(id) = self.ids.remove(&ch.entity) {
                        self.dirty.remove(&id);
                        if !self.removed.contains(&id) {
                            self.removed.push(id);
                        }
                    }
                }
                ComponentChangeKind::Mutated => {}
            },
            Kind::Meta => match ch.kind {
                ComponentChangeKind::Inserted => {
                    if let Some((oid, iid)) = instance_key(world, ch.entity) {
                        self.inst.insert(ch.entity, (oid.clone(), iid.clone()));
                        let d = self.dirty.entry(oid).or_default();
                        d.added.insert(iid);
                        d.last_us = now_us;
                    }
                }
                ComponentChangeKind::Removed => {
                    if let Some((oid, iid)) = self.inst.remove(&ch.entity) {
                        let d = self.dirty.entry(oid).or_default();
                        if !d.added.remove(&iid) {
                            d.removed.insert(iid);
                        }
                        d.last_us = now_us;
                    }
                }
                ComponentChangeKind::Mutated => {}
            },
            Kind::Class => {
                if ch.kind == ComponentChangeKind::Removed {
                    return;
                }
                let key = self
                    .inst
                    .get(&ch.entity)
                    .cloned()
                    .or_else(|| instance_key(world, ch.entity));
                if let Some((oid, iid)) = key {
                    let d = self.dirty.entry(oid).or_default();
                    if !d.added.contains(&iid) {
                        d.data.insert(iid);
                    }
                    d.last_us = now_us;
                }
            }
            _ => {
                if ch.kind == ComponentChangeKind::Removed {
                    return;
                }
                if kind == Kind::Transform {
                    if let Some(wrote) = self.echo.remove(&ch.entity) {
                        // Still what this thread wrote: not a local edit. If it
                        // differs, someone else has moved it since.
                        if world.get::<Transform>(ch.entity).map(|t| t.load()) == Some(wrote) {
                            return;
                        }
                    }
                }
                let id = match self.ids.get(&ch.entity) {
                    Some(id) => id.clone(),
                    None => match world.stable_id_of(ch.entity) {
                        Some(id) => id.to_string(),
                        None => return,
                    },
                };
                let d = self.dirty.entry(id).or_default();
                match kind {
                    Kind::Transform => d.transform = true,
                    Kind::Name => d.name = true,
                    Kind::Visibility => d.visibility = true,
                    Kind::Props => d.props = true,
                    Kind::Parent => d.parent = true,
                    Kind::Order => d.order = true,
                    _ => {}
                }
                d.last_us = now_us;
            }
        }
    }

    /// This thread is writing `value` to `entity`'s transform under a read lock
    /// (after [`Watch::collect`]): the change is its own.
    pub fn expect_echo(&mut self, entity: Entity, value: TransformValue) {
        if self.primed {
            self.echo.insert(entity, value);
        }
    }

    /// [`Watch::expect_echo`] for everything [`objects::move_object`] wrote.
    pub fn expect_moved(&mut self, world: &World, moved: &objects::Moved) {
        if let Some((entity, value)) = moved.written {
            self.expect_echo(entity, value);
        }
        for child in &moved.children {
            let Some(entity) = world.entity_for(child) else {
                continue;
            };
            if let Some(value) = world.get::<Transform>(entity).map(|t| t.load()) {
                self.expect_echo(entity, value);
            }
        }
    }

    /// Skip everything recorded since the last read: it was this thread's own write.
    /// Only for writes made under the scene's write lock.
    pub fn discard(&mut self, world: &World) {
        if !self.primed {
            return;
        }
        let rev = world.revision();
        if rev == self.rev {
            return;
        }
        self.echo.clear();
        let mut scratch = std::mem::take(&mut self.scratch);
        for i in 0..self.cursors.len() {
            scratch.clear();
            let mut cursor = self.cursors[i].2;
            let read = world.read_changes(&mut cursor, &mut scratch);
            self.cursors[i].2 = cursor;
            if read == ChangeRead::Overflowed {
                continue;
            }
            // Keep the id maps true: our own spawns and removals change them.
            match self.cursors[i].0 {
                Kind::Id => {
                    for ch in &scratch {
                        match ch.kind {
                            ComponentChangeKind::Inserted => {
                                if let Some(id) = world.stable_id_of(ch.entity) {
                                    self.ids.insert(ch.entity, id.to_string());
                                }
                            }
                            ComponentChangeKind::Removed => {
                                self.ids.remove(&ch.entity);
                            }
                            ComponentChangeKind::Mutated => {}
                        }
                    }
                }
                Kind::Meta => {
                    for ch in &scratch {
                        match ch.kind {
                            ComponentChangeKind::Inserted => {
                                if let Some(k) = instance_key(world, ch.entity) {
                                    self.inst.insert(ch.entity, k);
                                }
                            }
                            ComponentChangeKind::Removed => {
                                self.inst.remove(&ch.entity);
                            }
                            ComponentChangeKind::Mutated => {}
                        }
                    }
                }
                _ => {}
            }
        }
        self.scratch = scratch;
        self.rev = rev;
    }

    /// Forget what is known about `ids` (a recorded edit covers them).
    pub fn forget(&mut self, ids: impl IntoIterator<Item = impl AsRef<str>>) {
        for id in ids {
            self.dirty.remove(id.as_ref());
            self.data.forget_object(id.as_ref());
            self.removed.retain(|r| r != id.as_ref());
        }
    }
}

/// The last value shared for each changed component instance (without its
/// instance id), per object, under a byte budget. A change to an instance with
/// a baseline is sent as the elements that differ (a stroke on a long array is
/// a few edits, not the array); without one, as one edit per top-level key.
/// Dropped whenever someone else's write or a recorded edit touches the object,
/// so a baseline is never older than the world it describes.
#[derive(Default)]
pub struct DataCache {
    by_object: HashMap<String, HashMap<String, (serde_json::Value, usize)>>,
    bytes: usize,
}

/// The most the cache holds; past it the whole cache is dropped (a change is
/// then sent per key, never wrong).
pub const DATA_CACHE_BYTES: usize = 16 * 1024 * 1024;

impl DataCache {
    pub fn get(&self, object: &str, instance: &str) -> Option<&serde_json::Value> {
        self.by_object.get(object)?.get(instance).map(|(v, _)| v)
    }

    pub fn put(&mut self, object: &str, instance: &str, value: serde_json::Value) {
        let size = value.to_string().len();
        if size > DATA_CACHE_BYTES / 2 {
            self.forget_object(object);
            return;
        }
        if self.bytes + size > DATA_CACHE_BYTES {
            self.by_object.clear();
            self.bytes = 0;
        }
        let slot = self.by_object.entry(object.to_string()).or_default();
        if let Some((_, old)) = slot.insert(instance.to_string(), (value, size)) {
            self.bytes -= old;
        }
        self.bytes += size;
    }

    pub fn forget_object(&mut self, object: &str) {
        if let Some(m) = self.by_object.remove(object) {
            self.bytes -= m.values().map(|(_, s)| *s).sum::<usize>();
        }
    }

    pub fn clear(&mut self) {
        self.by_object.clear();
        self.bytes = 0;
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::{new_scene, SpawnObject};

    #[test]
    fn shared_writes_are_seen_and_the_threads_own_are_not() {
        let mut scene = new_scene();
        scene
            .world
            .spawn_object(SpawnObject::new("a").with_id("a"))
            .unwrap();
        let world = &scene.world;
        let mut watch = Watch::default();
        watch.prime(world);

        // A local edit through shared access.
        assert!(objects::set_transform(
            world,
            "a",
            Some([1.0; 3]),
            None,
            None
        ));
        watch.collect(world, 1);
        assert!(watch.dirty["a"].transform);
        watch.dirty.clear();

        // The net thread's own write.
        let moved = objects::move_object(world, "a", Some([2.0; 3]), None, None);
        watch.expect_moved(world, &moved);
        watch.collect(world, 2);
        assert!(watch.dirty.is_empty(), "{:?}", watch.dirty);

        // Moved locally before the next read: seen.
        let moved = objects::move_object(world, "a", Some([3.0; 3]), None, None);
        watch.expect_moved(world, &moved);
        assert!(objects::set_transform(
            world,
            "a",
            Some([4.0; 3]),
            None,
            None
        ));
        watch.collect(world, 3);
        assert!(watch.dirty["a"].transform);
    }
}
