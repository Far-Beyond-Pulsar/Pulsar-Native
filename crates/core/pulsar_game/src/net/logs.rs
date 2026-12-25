//! Components' logs ([`pulsar_class::replication::ReplicatedLogRegistration`]) on their
//! way from the server to the players: what is new in them, in order, to
//! everyone. They go by the bulk channel, which waits for nothing that the
//! game cannot go on without and overtakes nothing of its own.

use std::collections::{HashMap, HashSet, VecDeque};

use bincode::{Decode, Encode};
use engine_backend::scene::SceneWorldExt as _;
use pulsar_class::replication::{self, ReplicatedLogRegistration};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

/// Which log it is: of the object `object`, by its stable id, the component
/// of class `class` that is the `nth` of those it has.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
struct Name {
    object: String,
    class: String,
    nth: u16,
}

/// A part of a log, as its component wrote it.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Piece {
    log: Name,
    bytes: Vec<u8>,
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

/// What the players of a server were told of the logs, by class.
#[derive(Default)]
pub(super) struct Told(HashMap<&'static str, replication::Told>);

impl Told {
    /// What is new since the last call.
    pub fn news(&mut self, world: &World) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for log in replication::logs() {
            let told = self.0.entry(log.class).or_default();
            (log.news)(world, told, &mut |instance, bytes| {
                if let Some(log) = name(world, log.class, instance) {
                    pieces.push(Piece { log, bytes });
                }
            });
        }
        pieces
    }
}

/// What a player heard of the logs and has not taken in.
#[derive(Default)]
pub(super) struct Waiting(VecDeque<(u32, Piece)>);

impl Waiting {
    /// `since`: when the level it is of began.
    pub fn add(&mut self, since: u32, piece: Piece) {
        self.0.push_back((since, piece));
    }

    /// Hand the components of the level that began at `since` what is theirs.
    /// What is of a later level waits for it, and what is of an object that
    /// is not here yet for that.
    pub fn take_in(&mut self, world: &mut World, since: u32) {
        let mut absent = HashSet::new();
        self.0.retain(|(of, piece)| {
            if *of != since || absent.contains(&piece.log) {
                return *of >= since;
            }
            let Name { object, class, nth } = &piece.log;
            let Some(log) = replication::logs().find(|log| log.class == class) else {
                tracing::error!(
                    "The server tells of a {class}'s log, which this game does not know"
                );
                return false;
            };
            let object = world.entity_for(object);
            let instance =
                object.and_then(|object| of_class(world, object, class).nth((*nth).into()));
            let Some(instance) = instance else {
                absent.insert(piece.log.clone());
                return true;
            };
            hand(log, world, instance, &piece.bytes);
            false
        });
    }
}

fn hand(log: &ReplicatedLogRegistration, world: &mut World, instance: Entity, bytes: &[u8]) {
    if let Err(error) = (log.hear)(world, instance, bytes) {
        tracing::error!(
            "What the server said of a {} is not here: {error}",
            log.class
        );
    }
}
