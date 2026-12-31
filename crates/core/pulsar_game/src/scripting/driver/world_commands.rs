//! Applying the world commands scripts queue (`world::spawn`,
//! `world::destroy`). Entry point: `ScriptDriver::apply_commands`.

use engine_backend::scene::SceneWorldExt;
use std::sync::Arc;

use engine_backend::scene::{ObjectType, SpawnObject, TransformValue};
use pulsar_class::ClassInstance;
use pulsar_scenedb::{Entity, World};

use super::copies::is_copied;
use super::{DriverReport, ScriptDriver};
use crate::scripting::commands::WorldCommand;
use crate::scripting::traits::{with_reply, TraitCheck};
use pulsar_events::builtin::{EntityDestroyed, EntitySpawned, TraitReplied};

/// Release what dropped commands reserved.
pub(super) fn discard_commands(world: &mut World, commands: Vec<WorldCommand>) {
    for command in commands {
        if let WorldCommand::Spawn { entity, .. } = command {
            if world.is_alive(entity) && world.stable_id_of(entity).is_none() {
                world.despawn(entity);
            }
        }
    }
}

impl ScriptDriver {
    pub fn apply_commands(
        &mut self,
        world: &mut World,
        commands: Vec<WorldCommand>,
        report: &mut DriverReport,
    ) {
        for command in commands {
            match command {
                WorldCommand::Spawn {
                    entity,
                    class,
                    parent,
                    position,
                    by: _,
                } => self.apply_spawn(world, entity, &class, parent, position, report),
                WorldCommand::Destroy { entity } if is_copied(world, entity) => {
                    let object = world.stable_id_of(entity);
                    tracing::warn!(object, "Not destroyed: another server of this world has it; an event of it that runs on the server can");
                }
                WorldCommand::Destroy { entity } => self.apply_destroy(world, entity, report),
                WorldCommand::SetViewTarget { entity, blend } => {
                    let target = (entity != Entity::DANGLING).then_some(entity);
                    self.set_view_target(world, target, blend);
                }
                WorldCommand::Remote(call) => self.pass_on(call),
                WorldCommand::Host(request) => self.host_requests.push(request),
                WorldCommand::CallTrait {
                    caller,
                    target,
                    trait_ref,
                    method,
                    args,
                } => self.apply_trait_call(
                    world,
                    (caller, target),
                    &trait_ref,
                    &method,
                    &args,
                    report,
                ),
                WorldCommand::RespawnPlayer { player } => {
                    self.respawn_player(world, player, report)
                }
                WorldCommand::SetSpawnPoint { position } => self.spawn_point = Some(position),
                WorldCommand::SetPlayerSpawnPoint { player, position } => {
                    if self.authority {
                        self.player_spawn_points.insert(player, position);
                    }
                }
                WorldCommand::EndMatch { won } => self.end_match(world, won),
                WorldCommand::SetMatchPhase { phase } => self.set_match_phase(world, phase),
            }
        }
    }

    /// A script's `trait::call`. Calling on an object that does not implement
    /// the trait does nothing; a trait nobody knows is reported.
    fn apply_trait_call(
        &mut self,
        world: &mut World,
        (caller, target): (Entity, Entity),
        trait_ref: &str,
        method: &str,
        args: &[pulsar_script_vm::Value],
        report: &mut DriverReport,
    ) {
        if !world.is_alive(target) {
            tracing::debug!(%trait_ref, %method, "trait call on an object that is gone");
            return;
        }
        let known = self
            .traits
            .trait_id(&self.project_root, trait_ref)
            .is_some();
        if known
            && !self.entity_implements_any(world, target, trait_ref)
            && self.entity_trait_check(world, target, trait_ref) != TraitCheck::Unknown
        {
            tracing::debug!(%trait_ref, %method, "the object does not implement the trait");
            return;
        }
        let (_, reply) =
            with_reply(|| self.call_trait(world, target, trait_ref, method, args, report));
        if let Some(reply) = reply {
            self.publish_reply(world, (caller, target), method, reply);
        }
    }

    /// Tell the script that called a trait method what the object replied.
    fn publish_reply(
        &mut self,
        world: &World,
        (caller, target): (Entity, Entity),
        method: &str,
        reply: pulsar_script_vm::Value,
    ) {
        use pulsar_script_vm::Value;
        if !world.is_alive(caller) {
            return;
        }
        let mut replied = TraitReplied {
            entity: caller.bits(),
            from: target.bits(),
            method: method.to_owned(),
            ..TraitReplied::default()
        };
        match reply {
            Value::Float(value) => replied.number = value,
            Value::Int(value) => replied.number = value as f64,
            Value::Bool(value) => replied.flag = value,
            Value::Str(value) => replied.text = value.to_string(),
            Value::Entity(value) => replied.object = value.bits(),
            // A component method can return what no event field holds.
            _ => return,
        }
        self.publish(pulsar_events::entity_channel(caller.bits()), replied);
    }

    pub(super) fn apply_spawn(
        &mut self,
        world: &mut World,
        entity: Entity,
        class: &str,
        parent: Option<Entity>,
        position: [f64; 3],
        report: &mut DriverReport,
    ) {
        self.spawn_instance(world, entity, class, None, parent, position, report);
    }

    /// [`Self::apply_spawn`] with the object's StableId given (`None`: the
    /// next spawn id of the class).
    #[expect(clippy::too_many_arguments)]
    pub(super) fn spawn_instance(
        &mut self,
        world: &mut World,
        entity: Entity,
        class: &str,
        stable_id: Option<String>,
        parent: Option<Entity>,
        position: [f64; 3],
        report: &mut DriverReport,
    ) {
        if !world.is_alive(entity) {
            return;
        }
        let template = self.resolve_class_ref(class).and_then(|entry| {
            if let Some(template) = self.templates.get(&entry.id) {
                return Some(Arc::clone(template));
            }
            match self.definition(&entry) {
                Ok(def) => {
                    let template = pulsar_class::template(&def);
                    self.templates
                        .insert(entry.id.clone(), Arc::clone(&template));
                    Some(template)
                }
                Err(error) => {
                    tracing::warn!(class = %entry.name, "Class definition unreadable: {error}");
                    None
                }
            }
        });
        let Some(template) = template else {
            let message = format!("world::spawn: class '{class}' is not in this project");
            tracing::warn!("{message}");
            report.failures.push(message);
            world.despawn(entity);
            return;
        };
        let parent = parent.filter(|p| world.is_alive(*p));
        // Parent-relative: a spawn under a parent is placed in that parent's space.
        let transform = TransformValue {
            position,
            ..TransformValue::default()
        };
        let def = &template.def;
        let stable_id = stable_id.unwrap_or_else(|| self.next_spawn_id(world, &def.name));
        let spec = SpawnObject {
            stable_id: Some(stable_id),
            name: def.name.clone(),
            parent,
            transform,
            visibility: Default::default(),
            object_type: ObjectType::Blueprint,
        };
        match pulsar_class::world::instantiate_template_into(
            world,
            &template,
            ClassInstance::default(),
            spec,
            entity,
        ) {
            Ok(_) => {
                self.publish(
                    pulsar_events::gamma::Channel::Global,
                    EntitySpawned {
                        entity: entity.bits(),
                    },
                );
                report.spawned.push(entity)
            }
            Err(error) => {
                let message = format!("world::spawn of '{}' failed: {error}", def.name);
                tracing::warn!("{message}");
                report.failures.push(message);
                world.despawn(entity);
            }
        }
    }

    /// A StableId for a spawned object: `<Class>_rt<n>`, `n` counting this
    /// driver's spawns, so a run spawns the same ids every time.
    pub(super) fn next_spawn_id(&mut self, world: &World, class_name: &str) -> String {
        loop {
            self.spawn_serial += 1;
            let id = format!("{class_name}_rt{}", self.spawn_serial);
            if world.entity_for(&id).is_none() {
                return id;
            }
        }
    }

    pub(super) fn apply_destroy(
        &mut self,
        world: &mut World,
        entity: Entity,
        report: &mut DriverReport,
    ) {
        if !world.is_alive(entity) {
            return;
        }
        // Parents before children; every script on the tree ends while its
        // components are still there.
        let mut tree = vec![entity];
        tree.extend(world.descendants_of(Some(entity)));
        for &node in &tree {
            self.stop(world, node, report);
        }
        for &node in &tree {
            self.publish(
                pulsar_events::gamma::Channel::Global,
                EntityDestroyed {
                    entity: node.bits(),
                },
            );
        }
        self.end_components(world, &tree);
        world.despawn_tree(entity);
        report.destroyed.push(entity);
    }

    /// Lend the host's component session for one run of the driver. Take it
    /// back with [`take_components`](Self::take_components).
    pub(crate) fn lend_components(
        &mut self,
        session: pulsar_world_registry::ComponentRuntimeState,
        events: pulsar_events::EventHub,
    ) {
        self.lent_components = Some((session, events));
    }

    pub(crate) fn take_components(
        &mut self,
    ) -> Option<pulsar_world_registry::ComponentRuntimeState> {
        self.lent_components.take().map(|(session, _)| session)
    }

    /// Run `end_play` for the components of the objects in `tree` while they
    /// are still in the world. Call it just before despawning them.
    pub(super) fn end_components(&mut self, world: &mut World, tree: &[Entity]) {
        let (session, events) = if let Some((session, events)) = self.lent_components.as_mut() {
            (session, &*events)
        } else if let Some(own) = self.own_lifecycle.as_mut() {
            own.parts()
        } else {
            return;
        };
        let ends = |owner| tree.contains(&owner);
        session.end_owned(world, events, &ends);
        pulsar_world_registry::flush_component_events(world, events);
    }
}

/// What a multiplayer client does to mirror the server (`crate::net`).
impl ScriptDriver {
    /// Whether this game is the server or alone.
    pub(crate) fn set_authority(&mut self, authority: bool) {
        self.authority = authority;
        if !authority {
            // Ids of this client's own spawns never meet the server's.
            self.spawn_serial = self.spawn_serial.max(1 << 40);
        }
    }

    /// Number what this game spawns so that no other zone of its world gives
    /// the same id; `zone` counts from 1.
    pub(super) fn number_spawns_from(&mut self, zone: u64) {
        // Below 2^53: a number any JSON reader has whole.
        self.spawn_serial = self.spawn_serial.max(zone << 42);
    }

    /// Whether someone plays in this game; not on a dedicated server.
    pub(crate) fn set_local_player(&mut self, local_player: bool) {
        self.local_player = local_player;
    }

    /// Build the server's instance of `class` in `entity`.
    pub(crate) fn spawn_mirrored(
        &mut self,
        world: &mut World,
        entity: Entity,
        class: &str,
        stable_id: String,
        position: [f64; 3],
    ) {
        let mut report = DriverReport::default();
        self.spawn_instance(
            world,
            entity,
            class,
            Some(stable_id),
            None,
            position,
            &mut report,
        );
    }

    /// The server destroyed `entity`: end its scripts and remove it.
    pub(crate) fn destroy_mirrored(&mut self, world: &mut World, entity: Entity) {
        let mut report = DriverReport::default();
        self.apply_destroy(world, entity, &mut report);
    }
}
