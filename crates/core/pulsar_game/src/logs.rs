//! Components' logs ([`pulsar_class::replication::ReplicatedLogRegistration`])
//! on their way: between the servers of a world in zones and to its gateways
//! ([`rules`], `tick::zones::logs`), and from a server or a gateway to the
//! players (`net::logs`).
//!
//! Nothing here knows what is in a log.

use std::collections::HashMap;
use std::hash::Hasher as _;
use std::sync::Arc;

use bincode::{Decode, Encode};
use engine_backend::scene::SceneWorldExt as _;
use pulsar_class::replication::{self, Entries, Heads, ReplicatedLogRegistration};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

#[cfg(test)]
pub(crate) mod diary;
pub(crate) mod rules;

use rules::{Here, Shelf};

/// Which log it is: of the object `object`, by its stable id, the component
/// of class `class` that is the `nth` of those it has.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
pub(crate) struct Name {
    pub object: String,
    pub class: String,
    pub nth: u16,
}

/// A part of a log, for the players.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) struct Piece {
    pub log: Name,
    /// How often the log began again before this.
    pub run: u32,
    pub said: Said,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) enum Said {
    /// The log began again: what was told of it is no more. It has so much
    /// now, which comes after this.
    Anew(Heads),
    Entries(Entries),
}

/// The components of `object` that are of class `class`.
fn of_class<'a>(
    world: &'a World,
    object: Entity,
    class: &'a str,
) -> impl Iterator<Item = Entity> + 'a {
    let instances = attachments::instances(world, object).into_iter();
    instances.filter(move |instance| {
        attachments::meta(world, *instance).is_some_and(|meta| meta.class_name == class)
    })
}

fn name(world: &World, class: &str, instance: Entity) -> Option<Name> {
    let object = attachments::owner_of(world, instance)?;
    let nth = of_class(world, object, class).position(|other| other == instance)?;
    Some(Name {
        object: world.stable_id_of(object)?.to_owned(),
        class: class.to_owned(),
        nth: nth.try_into().ok()?,
    })
}

/// The kind of log that components of `class` have.
pub(crate) fn kind_of(class: &str) -> Option<&'static ReplicatedLogRegistration> {
    replication::logs().find(|log| log.class == class)
}

/// The component whose log `name` is.
pub(crate) fn instance_of(world: &World, name: &Name) -> Option<Entity> {
    let object = world.entity_for(&name.object)?;
    of_class(world, object, &name.class).nth(name.nth.into())
}

/// A log in the world.
pub(crate) struct Found {
    pub kind: &'static ReplicatedLogRegistration,
    pub instance: Entity,
}

/// The logs in the world, by name, as of the last [`look`](Self::look).
#[derive(Default)]
pub(crate) struct Finder {
    /// What each component's log is called: asked once for each.
    names: HashMap<Entity, Name>,
    found: HashMap<Name, Found>,
}

impl Finder {
    /// Find the logs in the world, handing each to `found`.
    pub fn look(&mut self, world: &World, mut found: impl FnMut(&Name, &Found)) {
        let before = std::mem::take(&mut self.names);
        self.found.clear();
        for kind in replication::logs() {
            (kind.each)(world, &mut |instance| {
                let known = before.get(&instance).cloned();
                let Some(name) = known.or_else(|| name(world, kind.class, instance)) else {
                    return;
                };
                let log = Found { kind, instance };
                found(&name, &log);
                self.names.insert(instance, name.clone());
                self.found.insert(name, log);
            });
        }
    }

    pub fn get(&self, name: &Name) -> Option<&Found> {
        self.found.get(name)
    }
}

/// The logs of a server's world, for [`rules`].
pub(crate) struct InWorld<'a> {
    pub world: &'a World,
    /// The level that is played.
    pub level: &'a str,
    pub finder: &'a mut Finder,
}

impl Shelf for InWorld<'_> {
    fn look(&mut self, here: &mut dyn FnMut(&Name, Here)) {
        let mut level = std::hash::DefaultHasher::new();
        level.write(self.level.as_bytes());
        let level = level.finish();
        let world = self.world;
        self.finder.look(world, |name, log| {
            let base = (log.kind.base)(world, log.instance);
            let heads = (log.kind.heads)(world, log.instance);
            // Another level may have a log of the same name.
            let base = base.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ level;
            here(name, Here { base, heads });
        });
    }

    fn digest(&self, name: &Name) -> u64 {
        let log = self.finder.get(name);
        log.map_or(0, |log| (log.kind.digest)(self.world, log.instance))
    }

    fn since(&self, name: &Name, from: &Heads, say: &mut dyn FnMut(Entries)) {
        if let Some(log) = self.finder.get(name) {
            (log.kind.since)(self.world, log.instance, from, say);
        }
    }
}

/// Hand a log what others wrote; `anew`: it began again. Returns what it has then; `None`: it did not
/// take it, which is logged.
pub(crate) fn hand(
    world: &mut World,
    kind: &ReplicatedLogRegistration,
    instance: Entity,
    anew: bool,
    entries: &[Entries],
) -> Option<Arc<Heads>> {
    if let Err(error) = (kind.hear)(world, instance, anew, entries) {
        tracing::error!(
            "What the server said of a {} is not here: {error}",
            kind.class
        );
        return None;
    }
    Some((kind.heads)(world, instance))
}
