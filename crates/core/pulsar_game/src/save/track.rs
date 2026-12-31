//! What changed in the world since its level loaded.
//!
//! A save must not look at every object of a large level on the frame it is
//! made, so the changes are followed as they happen: SceneDB journals every
//! write to a component type someone reads, and [`ChangeTracker::follow`]
//! reads the journals once a tick. Its cost follows what changes, not what
//! the level holds. A journal that ran over (more than 65,536 writes to one
//! type in one tick) marks everything of that type as changed: the save is
//! then slower to make and still right, because the encoder compares with the
//! level file and drops what is the same.

use std::collections::{HashMap, HashSet};

use engine_backend::scene::{
    attachments, sublevel_display, Name, ObjectType, RenderProps, StableId, Transform, Visibility,
};
use pulsar_scenedb::{
    ChangeCursor, ChangeRead, Component, ComponentChange, ComponentChangeKind, Entity, World,
};
use pulsar_world_registry::pulsar_scene_model::attachments::{
    ComponentAttachments, ComponentMeta, ComponentOwner,
};
use pulsar_world_registry::pulsar_scene_model::Parent;

use super::format::SaveData;
use crate::roles::RoleEntity;
use crate::scripting::driver::PlayerSpawn;

/// What a cursor watches, and so what a change it reads means.
enum Watched {
    Identity,
    Transform,
    Visibility,
    Parent,
    /// The list of an object's component instances.
    Attachments,
    /// A component instance's owner and enabled flag.
    Owner,
    /// A component class, by name.
    Class(&'static str),
    /// What an object made in play is made from, besides its components.
    Making,
}

/// What changed since the last cut of a world that is kept (`save::news`).
#[derive(Default)]
pub(crate) struct Recent {
    pub(crate) appeared: HashSet<Entity>,
    pub(crate) died: HashSet<Entity>,
    pub(crate) moved: HashSet<Entity>,
    pub(crate) shown: HashSet<Entity>,
    pub(crate) reparented: HashSet<Entity>,
    pub(crate) restructured: HashSet<Entity>,
    /// Component instances.
    pub(crate) written: HashSet<Entity>,
    /// Objects made from something else now.
    pub(crate) remade: HashSet<Entity>,
    /// Something changed and is not in here.
    pub(crate) incomplete: bool,
}

impl Recent {
    fn note(&mut self, watched: &Watched, change: &ComponentChange) {
        let removed = change.kind == ComponentChangeKind::Removed;
        let set = match watched {
            Watched::Identity if removed => &mut self.died,
            Watched::Identity => &mut self.appeared,
            Watched::Parent => &mut self.reparented,
            Watched::Making => &mut self.remade,
            _ if removed => return,
            Watched::Transform => &mut self.moved,
            Watched::Visibility => &mut self.shown,
            Watched::Attachments => &mut self.restructured,
            Watched::Owner | Watched::Class(_) => &mut self.written,
        };
        set.insert(change.entity);
    }
}

/// The changes of one level since it loaded; see the module doc.
pub(crate) struct ChangeTracker {
    cursors: Vec<(Watched, ChangeCursor)>,
    /// The level's own objects that are in the world or were taken out by
    /// play, and their ids: how one that is gone is still known by name. An
    /// object of a streaming level is here only while its cell is in.
    pub(crate) level: HashMap<Entity, String>,
    /// Those of them whose cells are out, by id. What a save keeps is decided
    /// once, as it is for a level that is there as a whole: one that comes back
    /// is in `level` again, also when play turned its Save Game rule off.
    out: HashSet<String>,
    /// Objects of the level already gone in the save it was loaded from.
    pub(crate) gone_before: Vec<String>,
    /// Objects that appeared since.
    pub(crate) appeared: HashSet<Entity>,
    pub(crate) moved: HashSet<Entity>,
    pub(crate) shown: HashSet<Entity>,
    pub(crate) reparented: HashSet<Entity>,
    /// Objects whose list of components changed.
    pub(crate) restructured: HashSet<Entity>,
    /// Component instances written, enabled or disabled.
    pub(crate) written: HashSet<Entity>,
    /// The same since the last cut, when the world is kept.
    pub(crate) recent: Option<Recent>,
    scratch: Vec<ComponentChange>,
}

fn holders<T: Component>(world: &World) -> impl Iterator<Item = Entity> + '_ {
    world.query::<&T>().map(|(entity, _)| entity)
}

impl ChangeTracker {
    /// Follow `world` from now, when its level is whole and nothing of
    /// gameplay ran on it. `is_level` says which objects are the level's.
    pub(crate) fn open(world: &World, is_level: &dyn Fn(Entity) -> bool) -> Self {
        let mut cursors = vec![
            (Watched::Identity, world.open_change_cursor::<StableId>()),
            // Coalesced: an object that moves many times a tick is one record.
            (
                Watched::Transform,
                world.open_change_cursor_coalesced::<Transform>(),
            ),
            (
                Watched::Visibility,
                world.open_change_cursor::<Visibility>(),
            ),
            (Watched::Parent, world.open_change_cursor::<Parent>()),
            (
                Watched::Attachments,
                world.open_change_cursor::<ComponentAttachments>(),
            ),
            (Watched::Owner, world.open_change_cursor::<ComponentOwner>()),
        ];
        for class in pulsar_world_registry::registered_world_component_classes() {
            if let Some(id) = pulsar_world_registry::component_id_for_class(class) {
                cursors.push((Watched::Class(class), world.open_change_cursor_id(id)));
            }
        }
        Self {
            cursors,
            level: world
                .query::<&StableId>()
                .filter(|(entity, _)| is_level(*entity))
                .map(|(entity, id)| (entity, id.0.clone()))
                .collect(),
            out: HashSet::new(),
            gone_before: Vec::new(),
            appeared: HashSet::new(),
            moved: HashSet::new(),
            shown: HashSet::new(),
            reparented: HashSet::new(),
            restructured: HashSet::new(),
            written: HashSet::new(),
            recent: None,
            scratch: Vec::new(),
        }
    }

    /// Also follow what changes from one cut to the next.
    pub(crate) fn follow_recent(&mut self, world: &World) {
        let making = [
            world.open_change_cursor::<Name>(),
            world.open_change_cursor::<ObjectType>(),
            world.open_change_cursor::<RenderProps>(),
            world.open_change_cursor::<RoleEntity>(),
            world.open_change_cursor::<PlayerSpawn>(),
        ];
        let making = making.map(|cursor| (Watched::Making, cursor));
        self.cursors.extend(making);
        self.recent = Some(Recent {
            incomplete: true,
            ..Recent::default()
        });
    }

    /// The level came from `save`: what it changed counts as changed, so the
    /// next save holds it too.
    pub(crate) fn seed(&mut self, world: &World, save: &SaveData) {
        // The level's own of an id that came back with a player is gone too.
        let spawned = (save.objects.iter()).filter(|(_, state)| state.spawned.is_some());
        let spawned = spawned.map(|(id, _)| id);
        self.gone_before = save.destroyed.iter().chain(spawned).cloned().collect();
        let by_id: HashMap<&str, Entity> = self
            .level
            .iter()
            .map(|(entity, id)| (id.as_str(), *entity))
            .collect();
        let mut spawned = Vec::new();
        let mut touched = Vec::new();
        for (id, state) in &save.objects {
            let Some(&entity) = by_id.get(id.as_str()) else {
                continue;
            };
            if state.spawned.is_some() {
                spawned.push(entity);
            }
            touched.push(entity);
        }
        for entity in touched {
            self.touch(world, entity);
        }
        for entity in spawned {
            self.level.remove(&entity);
            self.appeared.insert(entity);
        }
    }

    /// Read what changed since the last call.
    pub(crate) fn follow(&mut self, world: &World) {
        profiling::profile_scope!("save::follow_changes");
        // What is new, or all that is there when that is not known.
        let mut arrived = Vec::new();
        for (watched, cursor) in &mut self.cursors {
            self.scratch.clear();
            let overflowed =
                world.read_changes(cursor, &mut self.scratch) == ChangeRead::Overflowed;
            if self.scratch.is_empty() && !overflowed {
                continue;
            }
            if let Some(recent) = &mut self.recent {
                recent.incomplete |= overflowed;
                for change in &self.scratch {
                    recent.note(watched, change);
                }
            }
            let changed = |kind| kind != ComponentChangeKind::Removed;
            let (set, removals_count) = match watched {
                Watched::Identity if overflowed => {
                    arrived.extend(holders::<StableId>(world));
                    continue;
                }
                Watched::Identity => {
                    let there = self.scratch.iter().filter(|change| changed(change.kind));
                    arrived.extend(there.map(|change| change.entity));
                    continue;
                }
                Watched::Making => continue,
                Watched::Transform => (&mut self.moved, false),
                Watched::Visibility => (&mut self.shown, false),
                // Losing its parent makes an object a top-level one.
                Watched::Parent => (&mut self.reparented, true),
                Watched::Attachments => (&mut self.restructured, false),
                Watched::Owner | Watched::Class(_) => (&mut self.written, false),
            };
            if !overflowed {
                set.extend(
                    self.scratch
                        .iter()
                        .filter(|change| removals_count || changed(change.kind))
                        .map(|change| change.entity),
                );
                continue;
            }
            match watched {
                Watched::Identity | Watched::Making => {}
                Watched::Transform => set.extend(holders::<Transform>(world)),
                Watched::Visibility => set.extend(holders::<Visibility>(world)),
                // An object that lost its parent is no longer in the query.
                Watched::Parent => set.extend(holders::<StableId>(world)),
                Watched::Attachments => set.extend(holders::<ComponentAttachments>(world)),
                Watched::Owner => set.extend(holders::<ComponentOwner>(world)),
                Watched::Class(class) => set.extend(
                    world
                        .query::<&ComponentMeta>()
                        .filter(|(_, meta)| meta.class_name == *class)
                        .map(|(entity, _)| entity),
                ),
            }
        }
        // `appeared` is what the level did not bring, nor a sublevel that came
        // in on its own (an edit in Play-in-Editor).
        for entity in arrived {
            if self.level.contains_key(&entity) {
                continue;
            }
            let id = world.get::<StableId>(entity);
            match id.filter(|_| sublevel_display::is_from_file(world, entity)) {
                Some(id) => {
                    self.level.insert(entity, id.0.clone());
                    self.appeared.remove(&entity);
                }
                None => {
                    self.appeared.insert(entity);
                }
            }
        }
    }

    /// Read what bringing cells of the level in and out did since the last
    /// [`follow`](Self::follow). None of it is a change: what arrived is the
    /// level's, what left is not gone. `streamed_out` says it of an id, and
    /// `changed` that play changed the object before it left: it is still
    /// changed.
    pub(crate) fn follow_streaming(
        &mut self,
        world: &World,
        is_level: &dyn Fn(Entity) -> bool,
        streamed_out: &dyn Fn(&str) -> bool,
        changed: &dyn Fn(&str) -> bool,
    ) {
        profiling::profile_scope!("save::follow_streaming");
        let mut back = Vec::new();
        for (watched, cursor) in &mut self.cursors {
            self.scratch.clear();
            let read = world.read_changes(cursor, &mut self.scratch);
            if let Some(recent) = &mut self.recent {
                recent.incomplete |= read == ChangeRead::Overflowed || !self.scratch.is_empty();
            }
            if !matches!(watched, Watched::Identity) {
                continue;
            }
            let overflowed = read == ChangeRead::Overflowed;
            let arrived: Vec<Entity> = if overflowed {
                let out = &mut self.out;
                self.level.retain(|entity, id| {
                    let stays = world.is_alive(*entity) || !streamed_out(id);
                    if !stays {
                        out.insert(id.clone());
                    }
                    stays
                });
                holders::<StableId>(world)
                    .filter(|entity| !self.appeared.contains(entity))
                    .collect()
            } else {
                let removed =
                    |change: &&ComponentChange| change.kind == ComponentChangeKind::Removed;
                for change in self.scratch.iter().filter(removed) {
                    self.out.extend(self.level.remove(&change.entity));
                }
                self.scratch.iter().map(|change| change.entity).collect()
            };
            for entity in arrived {
                if let Some(id) = world.get::<StableId>(entity) {
                    let was_out = self.out.remove(&id.0);
                    if (was_out || is_level(entity)) && !self.level.contains_key(&entity) {
                        self.level.insert(entity, id.0.clone());
                        if changed(&id.0) {
                            back.push(entity);
                        }
                    }
                }
            }
        }
        for entity in back {
            self.touch(world, entity);
        }
    }

    /// Of the level's objects that play took out, those that `is_forgotten` says
    /// so of come back as the level has them.
    pub(crate) fn forget_the_gone(&mut self, world: &World, is_forgotten: &dyn Fn(&str) -> bool) {
        self.gone_before.retain(|id| !is_forgotten(id));
        self.level
            .retain(|entity, id| world.is_alive(*entity) || !is_forgotten(id));
        self.cut_whole();
    }

    /// The next cut of a world that is kept says all there is.
    pub(crate) fn cut_whole(&mut self) {
        if let Some(recent) = &mut self.recent {
            recent.incomplete = true;
        }
    }

    /// Everything of `entity` may be other than the level has it.
    fn touch(&mut self, world: &World, entity: Entity) {
        self.moved.insert(entity);
        self.shown.insert(entity);
        self.reparented.insert(entity);
        self.restructured.insert(entity);
        self.written.extend(attachments::instances(world, entity));
    }

    /// Drop what is gone from the sets, so a long session that spawns and
    /// destroys does not grow them.
    pub(crate) fn forget_the_dead(&mut self, world: &World) {
        for set in [
            &mut self.appeared,
            &mut self.moved,
            &mut self.shown,
            &mut self.reparented,
            &mut self.restructured,
            &mut self.written,
        ] {
            set.retain(|entity| world.is_alive(*entity));
        }
    }
}
