//! Deferred world changes requested by scripts: `world::spawn`,
//! `world::spawn_child` and `world::destroy`.
//!
//! A native runs while the script phase holds the world, so these natives
//! never build or tear down objects themselves. They append a
//! [`WorldCommand`] to the queue of the [`ScriptDriver`](super::ScriptDriver)
//! frame that is running on this thread, and the driver applies the queue,
//! in order, at the end of its script phase:
//!
//! - **spawn** reserves the new object's entity at once (a bare entity with
//!   no components), so the script gets a usable `Entity` back. At the end
//!   of the phase the entity becomes a full class instance (scene object,
//!   `ClassInstance`, every prefab component); its script's `begin_play`
//!   runs at the next reconcile, in spawn order. Until then the entity has
//!   no components, so component access on it resolves to nothing.
//! - **destroy** (also under its older name, `entity::despawn`) runs the
//!   `end_play` of every script instance on the object and its descendants
//!   (while their components still exist), then despawns the object tree.
//! - **set_view_target** points the local player's view at an object
//!   (`view_target`), and **blend_view_target** moves it there over a time;
//!   both take effect at the end of the phase too.
//!
//! # Naming a class
//!
//! `class` is a string: the class **GUID** (`class.json`'s `class_id`, what
//! levels store) or the class **name** (its directory under `src/classes`).
//! The GUID is tried first. A GUID survives renaming the class; a name is
//! what a person types. Unknown classes are logged and the reserved entity
//! is released.
//!
//! Outside a driver frame (a native called directly by a host that runs no
//! driver) there is no queue: spawn returns `entity::none()` and destroy
//! does nothing, both with a warning.

use std::cell::RefCell;

use engine_backend::scene::attachments;
use engine_backend::scene::hierarchy_transform::world_transform_of;
use pulsar_class::ClassInstance;
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{Host, NativeFn, NativeRegistration};

use crate::view_target::{BlendCurve, ViewBlend};

/// One deferred world change.
#[derive(Clone, Debug, PartialEq)]
pub enum WorldCommand {
    /// Make the reserved `entity` an instance of `class` (GUID or name).
    Spawn {
        entity: Entity,
        class: String,
        /// Parent object; `position` is then relative to it.
        parent: Option<Entity>,
        /// f64, as `Transform.position`: a planet's surface is millions of
        /// metres out.
        position: [f64; 3],
        /// The object whose script asked for it.
        by: Option<Entity>,
    },
    /// End the scripts on `entity` and its descendants, then despawn them.
    Destroy { entity: Entity },
    /// The local player's view follows `entity` (`Entity::DANGLING` clears
    /// it), which it gets to by `blend`. See `ScriptDriver::set_view_target`.
    SetViewTarget { entity: Entity, blend: ViewBlend },
    /// Replace the character of `player` (the one at this machine when
    /// `None`) with a new one, possessed again (`game::respawn_player`).
    RespawnPlayer { player: Option<i64> },
    /// Where the player's character spawns from now on in this level.
    SetSpawnPoint { position: [f64; 3] },
    /// Where `player`'s own character spawns from now on in this level
    /// (`game::set_player_spawn_point`), before the level's spawn point.
    SetPlayerSpawnPoint { player: i64, position: [f64; 3] },
    /// The match is over (`game::end_match`).
    EndMatch { won: bool },
    /// The match moves to another phase (`game::set_match_phase`).
    SetMatchPhase { phase: String },
    /// A request to the host (a level load, the input mode, quitting): the
    /// `game::` natives. The driver keeps it for the tick loop
    /// (`ScriptDriver::take_host_requests`).
    Host(crate::game_control::HostRequest),
    /// Call an event on another machine ([`super::remote`]).
    Remote(super::remote::RemoteCall),
    /// Call a trait method on `target` (`trait::call`), on behalf of `caller`
    /// (who hears the reply; dangling for a script with no object).
    CallTrait {
        caller: Entity,
        target: Entity,
        trait_ref: String,
        method: String,
        args: Vec<pulsar_script_vm::Value>,
    },
}

thread_local! {
    /// The queue of the driver frame running on this thread.
    static QUEUE: RefCell<Option<Vec<WorldCommand>>> = const { RefCell::new(None) };
}

/// A driver frame's command queue, installed for this thread while the
/// scope lives. Scopes nest: the previous queue comes back on drop.
pub(crate) struct CommandScope {
    previous: Option<Vec<WorldCommand>>,
    finished: bool,
    /// What `trait::implements` reads while this frame runs.
    traits: Option<super::traits::ViewGuard>,
    /// What the `object::*` natives read while this frame runs.
    variables: Option<super::object_natives::SnapshotGuard>,
}

impl CommandScope {
    pub(crate) fn begin() -> Self {
        let previous = QUEUE.with(|q| q.borrow_mut().replace(Vec::new()));
        Self {
            previous,
            finished: false,
            traits: None,
            variables: None,
        }
    }

    pub(crate) fn set_traits(&mut self, view: super::traits::ViewGuard) {
        self.traits = Some(view);
    }

    /// Give the frame's scripts `snapshot`, replacing an older copy.
    pub(crate) fn set_variables(&mut self, snapshot: super::object_natives::Snapshot) {
        match &self.variables {
            Some(guard) => guard.refresh(snapshot),
            None => self.variables = Some(super::object_natives::SnapshotGuard::install(snapshot)),
        }
    }

    /// Everything queued so far; the scope keeps collecting afterwards.
    pub(crate) fn take(&mut self) -> Vec<WorldCommand> {
        QUEUE.with(|q| {
            q.borrow_mut()
                .as_mut()
                .map(std::mem::take)
                .unwrap_or_default()
        })
    }

    /// End the scope, returning what is still queued.
    pub(crate) fn finish(mut self) -> Vec<WorldCommand> {
        let left = self.take();
        self.restore();
        left
    }

    fn restore(&mut self) {
        if !self.finished {
            self.finished = true;
            let previous = self.previous.take();
            QUEUE.with(|q| *q.borrow_mut() = previous);
        }
    }
}

impl Drop for CommandScope {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Queue `command` on this thread's driver frame. `false` when no driver
/// frame is running.
pub(crate) fn queue(command: WorldCommand) -> bool {
    QUEUE.with(|q| match q.borrow_mut().as_mut() {
        Some(queue) => {
            queue.push(command);
            true
        }
        None => false,
    })
}

/// Whether this driver frame will destroy `entity` when it ends.
fn being_destroyed(entity: Entity) -> bool {
    QUEUE.with(|q| {
        q.borrow().as_ref().is_some_and(|queue| {
            queue
                .iter()
                .any(|command| *command == WorldCommand::Destroy { entity })
        })
    })
}

/// The objects of `class` (its name or GUID), in entity order. One queued
/// for destruction is gone already; one spawned in this script phase is not
/// an instance yet.
fn of_class(world: &World, class: &str) -> Vec<Entity> {
    let mut found: Vec<Entity> = world
        .query::<&ClassInstance>()
        .filter(|(_, instance)| {
            instance.class_name.trim_end_matches(".class") == class
                || instance.class.as_str() == class
        })
        // `ClassInstance` is a component of the object.
        .filter_map(|(component, _)| attachments::owner_of(world, component))
        .filter(|entity| !being_destroyed(*entity))
        .collect();
    found.sort_unstable_by_key(|entity| entity.bits());
    found.dedup();
    found
}

/// The object of `class` nearest to `from`, other than `from` itself.
fn nearest_of_class(world: &World, class: &str, from: Entity) -> Entity {
    let position = |entity| world_transform_of(world, entity).map(|t| t.position);
    let Some(origin) = position(from) else {
        return Entity::DANGLING;
    };
    let distance = |p: [f64; 3]| (0..3).map(|i| (p[i] - origin[i]).powi(2)).sum::<f64>();
    of_class(world, class)
        .into_iter()
        .filter(|entity| *entity != from)
        .filter_map(|entity| Some((distance(position(entity)?), entity)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(Entity::DANGLING, |(_, entity)| entity)
}

fn has_queue() -> bool {
    QUEUE.with(|q| q.borrow().is_some())
}

fn set_view_target(native: &str, entity: Entity, blend: ViewBlend) {
    if !queue(WorldCommand::SetViewTarget { entity, blend }) {
        tracing::warn!("{native} called outside a script driver frame; the view is unchanged");
    }
}

fn spawn(host: &mut Host<'_>, parent: Option<Entity>, class: String, position: [f64; 3]) -> Entity {
    if !has_queue() {
        tracing::warn!(class = %class, "world::spawn called outside a script driver frame; nothing spawned");
        return Entity::DANGLING;
    }
    if let Some(parent) = parent {
        if parent == Entity::DANGLING || !host.world().is_alive(parent) {
            tracing::warn!(class = %class, "world::spawn_child: the parent is not live; nothing spawned");
            return Entity::DANGLING;
        }
    }
    let by = host.bound_entity();
    let Ok(world) = host.world_mut() else {
        tracing::warn!(class = %class, "world::spawn needs write access; nothing spawned");
        return Entity::DANGLING;
    };
    let entity = world.spawn();
    queue(WorldCommand::Spawn {
        entity,
        class,
        parent,
        position,
        by,
    });
    entity
}

/// Queue the destruction of `entity` for the native `name`.
fn destroy(name: &str, entity: Entity) {
    if entity == Entity::DANGLING {
        return;
    }
    if !queue(WorldCommand::Destroy { entity }) {
        tracing::warn!("{name} called outside a script driver frame; nothing destroyed");
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::spawn")
                .doc(
                    "Spawn an instance of a class (its GUID or its name) at a world position. \
                     The entity is returned at once; the object and its components are built at \
                     the end of the script phase, and its script starts next frame.",
                )
                .attr("category", "World")
                .params(["class", "x", "y", "z"])
                .build(|host: &mut Host<'_>, class: String, x: f64, y: f64, z: f64| {
                    spawn(host, None, class, [x, y, z])
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::spawn_child")
                .doc(
                    "Spawn an instance of a class (its GUID or its name) as a child of `parent`, \
                     at a position relative to it. Built at the end of the script phase, like \
                     world::spawn.",
                )
                .attr("category", "World")
                .params(["parent", "class", "x", "y", "z"])
                .build(|host: &mut Host<'_>, parent: Entity, class: String, x: f64, y: f64, z: f64| {
                    spawn(host, Some(parent), class, [x, y, z])
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::destroy")
                .doc(
                    "Destroy an object and its children at the end of the script phase. Their \
                     scripts get end_play first.",
                )
                .attr("category", "World")
                .params(["entity"])
                .build(|entity: Entity| destroy("world::destroy", entity))
        },
    }
}

// The older name of `world::destroy`, which saved graphs use: one behaviour,
// so an object never goes while its script still runs.
inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("entity::despawn")
                .doc(
                    "The same as world::destroy: destroy an object and its children at the end of \
                     the script phase. Their scripts get end_play first.",
                )
                .attr("category", "Entity")
                .params(["entity"])
                .build(|entity: Entity| destroy("entity::despawn", entity))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::set_view_target")
                .doc(
                    "Make the local player's view follow an object: the best enabled \
                     CameraComponent on it, or beneath it, is the game's camera. A dangling \
                     entity clears the target. This is a cut: Set View Target with Blend moves \
                     there. Possession sets it to the possessed character and clears it when \
                     the possession ends; applied at the end of the script phase.",
                )
                .attr("category", "World")
                .params(["entity"])
                .build(|entity: Entity| {
                    set_view_target("world::set_view_target", entity, ViewBlend::CUT);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::blend_view_target")
                .doc(
                    "Move the local player's view to an object over some seconds of game time, \
                     from the camera shown now: the best enabled CameraComponent on it, or \
                     beneath it, is then the game's camera. Both cameras may move meanwhile. \
                     The curve is `Ease In Out`, `Linear`, `Ease In` or `Ease Out`. A dangling \
                     entity goes back to the level's own camera; 0 seconds is a cut. Called \
                     again for the same object it goes on as it was, and for another it turns \
                     there from where the view is.",
                )
                .attr("category", "World")
                .attr("display_name", "Set View Target with Blend")
                .attr("pin_type.curve", "BlendCurveName")
                .params(["entity", "seconds", "curve"])
                .build(|entity: Entity, seconds: f64, curve: String| {
                    let curve = BlendCurve::parse(&curve).unwrap_or_else(|| {
                        tracing::warn!(
                            curve = %curve,
                            "world::blend_view_target: the curve is `Ease In Out`, `Linear`, \
                             `Ease In` or `Ease Out`; using `Ease In Out`"
                        );
                        BlendCurve::default()
                    });
                    let blend = ViewBlend::over(seconds as f32).with_curve(curve);
                    set_view_target("world::blend_view_target", entity, blend);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::find_all_of_class")
                .doc(
                    "Every object in the world that is an instance of a class (its name or \
                     its GUID): every door, every enemy left. Objects destroyed this frame \
                     are left out; ones spawned this frame appear next frame.",
                )
                .side_effect_free()
                .attr("category", "World")
                .attr("display_name", "Find All Objects of Class")
                .params(["class"])
                .build(|host: &mut Host<'_>, class: String| of_class(host.world(), &class))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::count_of_class")
                .doc(
                    "How many instances of a class (its name or its GUID) are in the world, \
                     counted as Find All Objects of Class does.",
                )
                .side_effect_free()
                .attr("category", "World")
                .attr("display_name", "Count Objects of Class")
                .params(["class"])
                .build(|host: &mut Host<'_>, class: String| {
                    of_class(host.world(), &class).len() as i64
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("world::nearest_of_class")
                .doc(
                    "The instance of a class nearest to an object (not the object itself); a \
                     null entity when there is none.",
                )
                .side_effect_free()
                .attr("category", "World")
                .attr("display_name", "Find Nearest Object of Class")
                .params(["class", "from"])
                .build(|host: &mut Host<'_>, class: String, from: Entity| {
                    nearest_of_class(host.world(), &class, from)
                })
        },
    }
}
