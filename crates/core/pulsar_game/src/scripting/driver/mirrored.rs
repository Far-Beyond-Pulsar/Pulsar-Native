//! A multiplayer client's class variables: what the server says they are.
//!
//! The network step hands over what arrived ([`ScriptDriver::hear`]); it is
//! written into the script before its next frame, and before `begin_play` for
//! an object that is new. The client's own scripts may write such a variable
//! too, so what the player sees can change at once instead of after a round
//! trip. When the server does not come to the same value, its own is back
//! after [`PATIENCE_S`]. What `begin_play` sets is overruled at once: the
//! object began long ago, on the server.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use engine_backend::scene::SceneWorldExt;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{same_value, ScriptRuntime, ValueReader, WireEntity};
use pulsar_script_vm::{Module, Value};
use pulsar_traits::builtin::{GAME_STATE_ROLE, GAME_STATE_TRAIT_ID};

use super::roles::SessionRole;
use super::ScriptDriver;
use crate::roles::RoleEntity;

/// How long a client's own value of a replicated variable stays.
const PATIENCE_S: f64 = 1.0;

/// The scripts' own values are compared with the server's in turns, this many
/// frames for all of them.
const TURNS: usize = 8;

/// One variable as the server has it.
struct Heard {
    bytes: Arc<[u8]>,
    /// `None`: not read yet.
    value: Option<Value>,
    /// It names an object that is not here.
    incomplete: bool,
    /// Since when the script has another value.
    differs: Option<f64>,
}

#[derive(Default)]
struct MirroredObject {
    /// What the server says of the class ([`replicated_schema`]), 0 when
    /// nothing runs for it there.
    schema: u32,
    /// By their place in `Module::replicated`.
    variables: BTreeMap<u16, Heard>,
    /// Some were not read yet.
    fresh: bool,
    /// Whether its `begin_play` was overruled.
    begun: bool,
    /// The class is another one here: its variables cannot be told apart.
    refused: bool,
}

/// What scripts know of the network: the objects by their numbers, and on a
/// client what the server says of them.
#[derive(Default)]
pub(super) struct Mirror {
    /// Which object each of the session's numbers is.
    names: HashMap<u32, Entity>,
    objects: HashMap<Entity, MirroredObject>,
    /// An object came since the last frame.
    grew: bool,
    /// Which [`TURNS`]th of the objects is compared next.
    turn: usize,
}

/// What both sides must agree on to number a class's replicated variables and
/// the functions they call on each other: their names, types and order.
pub(crate) fn replicated_schema(module: &Module) -> u32 {
    let mut hash = 0x811C_9DC5u32;
    let mut add = |text: &str| {
        for byte in text.bytes().chain([0]) {
            hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
        }
    };
    for replicated in &module.replicated {
        if let Some(variable) = module.variables.get(replicated.variable as usize) {
            add(&variable.name);
            add(&variable.ty.to_string());
        }
    }
    for remote in &module.remote {
        if let Some(function) = module.functions.get(remote.function as usize) {
            add(&function.name);
            for ty in &function.params {
                add(&ty.to_string());
            }
        }
    }
    hash
}

impl Mirror {
    /// Whether the server's version of `entity`'s class is another one.
    pub fn refuses(&self, entity: Entity) -> bool {
        self.objects
            .get(&entity)
            .is_some_and(|object| object.refused)
    }

    pub fn names(&self) -> &HashMap<u32, Entity> {
        &self.names
    }
}

impl MirroredObject {
    /// Read what was not read yet, and write it into the script.
    fn take(
        &mut self,
        (runtime, instance): (&mut ScriptRuntime, &str),
        entity: &mut dyn FnMut(WireEntity<'_>) -> Option<Entity>,
        grew: bool,
    ) {
        let Some(module) = runtime.module_of(instance).cloned() else {
            return;
        };
        self.fresh = false;
        let known = self.schema != 0;
        if known && !self.refused && replicated_schema(&module) != self.schema {
            self.refused = true;
            tracing::error!(
                class = %module.name,
                "The server has another version of this class; its variables do not replicate"
            );
        }
        if self.refused {
            self.variables.clear();
            return;
        }
        for (place, heard) in &mut self.variables {
            if heard.value.is_some() && !(heard.incomplete && grew) {
                continue;
            }
            let Some(variable) = module.replicated.get(usize::from(*place)) else {
                continue;
            };
            let ty = &module.variables[variable.variable as usize].ty;
            heard.incomplete = false;
            let incomplete = &mut heard.incomplete;
            let read = ValueReader::new(&heard.bytes).read(ty, &mut |named| {
                entity(named).unwrap_or_else(|| {
                    *incomplete = true;
                    Entity::DANGLING
                })
            });
            let value = match read {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(class = %module.name, "Unreadable variable: {error}");
                    continue;
                }
            };
            heard.differs = None;
            write(runtime, instance, variable.variable, value.clone());
            heard.value = Some(value);
        }
    }

    /// Put the server's values back where the script's own stayed too long.
    fn overrule(&mut self, runtime: &mut ScriptRuntime, instance: &str) {
        let first = !self.begun && runtime.has_begun(instance);
        self.begun |= first;
        let Some(module) = runtime.module_of(instance).cloned() else {
            return;
        };
        let now = runtime.time();
        for (place, heard) in &mut self.variables {
            let (Some(value), Some(variable)) =
                (&heard.value, module.replicated.get(usize::from(*place)))
            else {
                continue;
            };
            let index = variable.variable;
            let own = runtime.variable_at(instance, index);
            if own.is_none_or(|own| same_value(own, value)) {
                heard.differs = None;
            } else if first || now - *heard.differs.get_or_insert(now) >= PATIENCE_S {
                heard.differs = None;
                write(runtime, instance, index, value.clone());
            }
        }
    }
}

fn write(runtime: &mut ScriptRuntime, instance: &str, variable: u32, value: Value) {
    if let Err(error) = runtime.set_variable_at(instance, variable, value) {
        tracing::warn!("{error}");
    }
}

impl ScriptDriver {
    /// The objects whose script started since the last call, or `all` that
    /// run. A server decides about those.
    pub(crate) fn take_starts(&mut self, all: bool) -> Vec<Entity> {
        let new = self.starts.replace(Vec::new());
        new.filter(|_| !all)
            .unwrap_or_else(|| self.by_instance.values().copied().collect())
    }

    /// `entity`, which the server made, plays `role` here too.
    pub(crate) fn adopt_role(&mut self, world: &mut World, entity: Entity, role: &str) {
        let Some(role) = pulsar_traits::roles::role(role) else {
            return;
        };
        let player = crate::roles::is_players(role.id).then(|| self.local_player_id());
        self.role_entities.retain(|owned| owned.role != role.id);
        self.role_entities.push(SessionRole {
            role: role.id,
            player,
            entity,
        });
        world.insert(entity, RoleEntity { role: role.id });
        if role.id == GAME_STATE_ROLE {
            self.queue_hook(entity, GAME_STATE_TRAIT_ID, "on_init", vec![]);
        }
    }

    /// A server's own numbers of the objects it replicates: these are new,
    /// those are not used any more.
    pub(crate) fn number(&mut self, new: impl Iterator<Item = (u32, Entity)>, gone: &[u32]) {
        self.mirror.names.extend(new);
        for net in gone {
            self.mirror.names.remove(net);
        }
    }

    /// The object number `net`.
    pub(crate) fn numbered(&self, net: u32) -> Option<Entity> {
        self.mirror.names.get(&net).copied()
    }

    /// `entity` is the server's object number `net`, whose class has this
    /// schema.
    pub(crate) fn mirror(&mut self, net: u32, entity: Entity, schema: u32) {
        self.mirror.names.insert(net, entity);
        self.mirror.grew = true;
        let object = MirroredObject {
            schema,
            ..MirroredObject::default()
        };
        self.mirror.objects.insert(entity, object);
    }

    /// The server does not tell of object `net` any more.
    pub(crate) fn unmirror(&mut self, net: u32) {
        if let Some(entity) = self.mirror.names.remove(&net) {
            self.mirror.objects.remove(&entity);
        }
    }

    /// `entity` is a copy of another zone's object, which says what its
    /// variables are.
    pub(super) fn mirror_copy(&mut self, entity: Entity) {
        self.mirror
            .objects
            .insert(entity, MirroredObject::default());
    }

    pub(super) fn unmirror_copy(&mut self, entity: Entity) {
        self.mirror.objects.remove(&entity);
    }

    /// Nor of any other: the level ended.
    pub(crate) fn unmirror_all(&mut self) {
        self.mirror = Mirror::default();
    }

    /// The server's value of replicated variable `place` of `entity`.
    pub(crate) fn hear(&mut self, entity: Entity, place: u16, bytes: Arc<[u8]>) {
        if let Some(object) = self.mirror.objects.get_mut(&entity) {
            let heard = Heard {
                bytes,
                value: None,
                incomplete: false,
                differs: None,
            };
            object.variables.insert(place, heard);
            object.fresh = true;
        }
    }

    /// Write what arrived into the scripts that run. Before `begin_play`.
    pub(super) fn take_mirrored(&mut self, world: &World) {
        let Mirror {
            names,
            objects,
            grew,
            ..
        } = &mut self.mirror;
        let grew = std::mem::take(grew);
        for (entity, object) in objects {
            if !object.fresh && !grew {
                continue;
            }
            let tracked = self.tracked.get(entity);
            let Some(instance) = tracked.and_then(|tracked| tracked.instance.as_deref()) else {
                continue;
            };
            let mut find = |named: WireEntity<'_>| match named {
                WireEntity::Nothing => Some(Entity::DANGLING),
                WireEntity::Numbered(net) => names.get(&net).copied(),
                WireEntity::Named(id) => world.entity_for(id),
            };
            object.take((&mut self.runtime, instance), &mut find, grew);
        }
    }

    /// After `begin_play`.
    pub(super) fn overrule_mirrored(&mut self) {
        self.mirror.turn = (self.mirror.turn + 1) % TURNS;
        let turn = self.mirror.turn;
        for (at, (entity, object)) in self.mirror.objects.iter_mut().enumerate() {
            if object.begun && at % TURNS != turn {
                continue;
            }
            let tracked = self.tracked.get(entity);
            if let Some(instance) = tracked.and_then(|tracked| tracked.instance.as_deref()) {
                object.overrule(&mut self.runtime, instance);
            }
        }
    }
}
