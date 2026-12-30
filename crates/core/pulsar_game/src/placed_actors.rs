//! Native script actors that a level places: an object with a
//! `NativeScriptComponent` runs the actor type the component names.
//!
//! A `scripts/` crate offers its types in `register_scripts`, with
//! [`TickLoop::offer_native_actor`](crate::tick::TickLoop::offer_native_actor).
//! Nothing runs until an object names one. Then the component is the actor's
//! instance: this module gives it a lifecycle table, so it plays by the rules
//! of every other component (level load, spawn, streaming, enable and disable,
//! removal, session end). Its `begin_play` makes the actor and keeps it in the
//! session's [`ActorBank`]; the owner object is the entity the actor is given.
//!
//! The name is read at `begin_play`. A type that no crate offers is a warning,
//! and the object runs nothing.
//!
//! No `ScriptTag` is needed for a hot reload: the component itself survives in
//! the world, and the new library offers its types again before the first tick.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use pulsar_class::native_script::{NativeScriptComponent, NATIVE_SCRIPT_COMPONENT};
use pulsar_scenedb::{Entity, World};

use crate::lifecycle::{with_actor, ActorBank, ActorCx, ActorTable, EngineActor, NativeActor};

type MakeActor = fn() -> Box<dyn NativeActor>;

/// The actor types the script crates offer, by type path
/// (`game_scripts::enemies::Spinner`). Clones share one map, like
/// [`ActorBank`]: the `TickLoop` keeps a handle and the session scope has one.
#[derive(Clone, Default)]
pub(crate) struct ActorTypes(Arc<Mutex<BTreeMap<&'static str, MakeActor>>>);

impl ActorTypes {
    fn offer(&self, type_path: &'static str, make: MakeActor) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(type_path, make);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// What makes `actor_type` of the package `script_crate`, or why nothing
    /// does.
    fn find(&self, script_crate: &str, actor_type: &str) -> Result<MakeActor, String> {
        // A package `my-scripts` is the crate `my_scripts` in a type path.
        let in_crate = format!("{}::", script_crate.replace('-', "_"));
        let in_module = format!("::{actor_type}");
        let types = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut nested = Vec::new();
        for (path, make) in types.iter() {
            let Some(rest) = path.strip_prefix(&in_crate) else {
                continue;
            };
            if rest == actor_type {
                return Ok(*make);
            }
            if rest.ends_with(&in_module) {
                nested.push((*path, *make));
            }
        }
        match nested.as_slice() {
            [(_, make)] => Ok(*make),
            [] => Err(format!(
                "the script crate `{script_crate}` offers no actor type `{actor_type}` \
                 (its `register_scripts` offers one with `game.offer_native_actor::<Type>()`)"
            )),
            several => Err(format!(
                "`{actor_type}` is the name of several actor types ({}): name one with its path \
                 in the crate",
                several
                    .iter()
                    .map(|(path, _)| *path)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

impl crate::tick::TickLoop {
    /// Let objects run the actor type `A`: an object whose
    /// `NativeScriptComponent` names this crate and `A` gets an actor of its
    /// own, made with `A::default()`, while the component lives. A `scripts/`
    /// crate calls this in its `register_scripts`.
    ///
    /// For one actor that runs without being placed in a level, use
    /// [`register_native_actor`](Self::register_native_actor).
    pub fn offer_native_actor<A: NativeActor + Default>(&mut self) {
        self.actor_types
            .offer(std::any::type_name::<A>(), || Box::new(A::default()));
    }
}

fn instances(world: &World, out: &mut Vec<Entity>) {
    out.extend(
        world
            .query::<&NativeScriptComponent>()
            .map(|(entity, _)| entity),
    );
}

fn is_instance(world: &World, entity: Entity) -> bool {
    world.get::<NativeScriptComponent>(entity).is_some()
}

fn begin_play(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
    let Some((script_crate, actor_type)) = world
        .get::<NativeScriptComponent>(instance)
        .map(|script| (script.script_crate.clone(), script.actor_type.clone()))
    else {
        return;
    };
    let found = match cx.session.resource::<ActorTypes>() {
        Some(types) => types.find(&script_crate, &actor_type),
        None => Err("this game has no script crate that offers actor types".to_owned()),
    };
    let make = match found {
        Ok(make) => make,
        Err(why) => {
            tracing::warn!(
                entity = cx.entity.bits(),
                "The object's NativeScriptComponent runs nothing: {why}"
            );
            return;
        }
    };
    let Some(bank) = cx.session.resource::<ActorBank>().cloned() else {
        return;
    };
    bank.insert(instance, make());
    with_actor(world, cx, instance, true, |actor, owner, world, cx| {
        actor.begin_play(owner, world, cx);
    });
}

fn tick(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity, delta_seconds: f32) {
    with_actor(world, cx, instance, true, |actor, owner, world, cx| {
        actor.tick(owner, world, cx, delta_seconds);
    });
}

fn end_play(world: &mut World, cx: &mut ActorCx<'_>) {
    let Some(instance) = cx.instance else {
        return;
    };
    with_actor(world, cx, instance, false, |actor, owner, world, cx| {
        actor.end_play(owner, world, cx);
    });
}

fn table() -> ActorTable {
    ActorTable {
        component_type: pulsar_scenedb::component_id::<NativeScriptComponent>,
        type_name: std::any::type_name::<NativeScriptComponent>(),
        instances,
        is_instance,
        construct: None,
        begin_play: Some(begin_play),
        tick: Some(tick),
        end_play: None,
        end_play_world: Some(end_play),
        handler_events: &[],
        event: None,
    }
}

inventory::submit! {
    EngineActor {
        class_name: NATIVE_SCRIPT_COMPONENT,
        table,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tick::TickLoop;
    use engine_backend::scene::lock::SceneLockExt as _;
    use engine_backend::scene::{attachments, SceneWorldExt, SpawnObject};
    use pulsar_core::TickMode;
    use pulsar_world_registry::attach_value;

    /// What an actor did, as a component on its owner: the test reads it there.
    #[derive(Clone, Debug, Default, PartialEq)]
    struct Did(Vec<&'static str>);

    fn did(world: &mut World, owner: Entity, what: &'static str) {
        let mut all = world.get::<Did>(owner).cloned().unwrap_or_default();
        all.0.push(what);
        world.insert(owner, all);
    }

    #[derive(Default)]
    struct Spinner {
        ticks: u32,
    }

    impl NativeActor for Spinner {
        fn begin_play(&mut self, owner: Entity, world: &mut World, _: &mut ActorCx<'_>) {
            did(world, owner, "begin");
        }

        fn tick(&mut self, owner: Entity, world: &mut World, _: &mut ActorCx<'_>, _: f32) {
            // State of its own: two objects never share an actor.
            self.ticks += 1;
            did(
                world,
                owner,
                if self.ticks == 1 { "first" } else { "later" },
            );
        }

        fn end_play(&mut self, owner: Entity, world: &mut World, _: &mut ActorCx<'_>) {
            if world.is_alive(owner) {
                did(world, owner, "end");
            }
        }
    }

    mod other {
        #[derive(Default)]
        pub(super) struct Twin;
        impl super::NativeActor for Twin {}
        pub(super) mod deeper {
            #[derive(Default)]
            pub(in super::super) struct Twin;
            impl super::super::NativeActor for Twin {}
        }
    }

    fn game() -> TickLoop {
        let mut game = TickLoop::new(TickMode::default(), 0);
        game.offer_native_actor::<Spinner>();
        game
    }

    fn place(game: &TickLoop, id: &str, script_crate: &str, actor_type: &str) -> (Entity, Entity) {
        let mut store = game.scene_store.write_traced();
        let object = store
            .world
            .spawn_object(SpawnObject::new(id).with_id(id))
            .expect("a new object");
        let instance = attach_value(
            &mut store.world,
            object,
            NativeScriptComponent::new(script_crate, actor_type),
        )
        .expect("the component attaches");
        (object, instance)
    }

    fn done(game: &TickLoop, object: Entity) -> Vec<&'static str> {
        let store = game.scene_store.read_traced();
        store
            .world
            .get::<Did>(object)
            .cloned()
            .unwrap_or_default()
            .0
    }

    #[test]
    fn a_placed_actor_plays_and_ends_with_its_component() {
        let mut game = game();
        let (first, instance) = place(&game, "first", "pulsar-game", "Spinner");
        let (second, _) = place(
            &game,
            "second",
            "pulsar_game",
            "placed_actors::tests::Spinner",
        );
        game.tick_once();
        game.tick_once();
        for object in [first, second] {
            assert_eq!(done(&game, object), ["begin", "first", "later"]);
        }
        {
            let mut store = game.scene_store.write_traced();
            attachments::detach(&mut store.world, instance);
        }
        game.tick_once();
        assert_eq!(done(&game, first), ["begin", "first", "later", "end"]);
        game.end_session();
        assert_eq!(
            done(&game, second),
            ["begin", "first", "later", "later", "end"]
        );
        assert_eq!(game.actor_bank.len(), 0);
    }

    /// Placed while the game plays (a spawned object, a streamed one).
    #[test]
    fn an_object_added_during_play_starts_its_actor() {
        let mut game = game();
        game.tick_once();
        let (object, _) = place(&game, "late", "pulsar_game", "Spinner");
        game.tick_once();
        assert_eq!(done(&game, object), ["begin", "first"]);
    }

    #[test]
    fn a_name_nobody_offers_runs_nothing() {
        let mut game = game();
        let (wrong_type, _) = place(&game, "a", "pulsar_game", "Spinnner");
        let (wrong_crate, _) = place(&game, "b", "somebody_else", "Spinner");
        game.tick_once();
        assert!(done(&game, wrong_type).is_empty() && done(&game, wrong_crate).is_empty());
        assert_eq!(game.actor_bank.len(), 0);
    }

    #[test]
    fn a_name_two_modules_share_needs_its_path() {
        let mut game = TickLoop::new(TickMode::default(), 0);
        game.offer_native_actor::<other::Twin>();
        game.offer_native_actor::<other::deeper::Twin>();
        let types = &game.actor_types;
        let why = types.find("pulsar_game", "Twin").err().expect("ambiguous");
        assert!(
            why.contains("other::Twin") && why.contains("deeper::Twin"),
            "{why}"
        );
        assert!(types.find("pulsar_game", "deeper::Twin").is_ok());
    }
}
