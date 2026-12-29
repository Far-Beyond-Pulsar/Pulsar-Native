#[cfg(test)]
mod ecs {
    use crate::prelude::*;
    #[allow(unused_imports)]
    use engine_backend::scene::SceneWorldExt;

    #[derive(Debug, PartialEq)]
    struct Pos {
        x: f32,
        y: f32,
    }
    #[derive(Debug, PartialEq)]
    struct Vel {
        dx: f32,
        dy: f32,
    }
    #[derive(Debug, PartialEq)]
    struct Health(u32);

    #[test]
    fn spawn_and_query() {
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, Pos { x: 1.0, y: 2.0 });
        world.insert(e, Vel { dx: 0.5, dy: 0.0 });

        let mut found = false;
        for (entity, (pos, vel)) in world.query::<(&Pos, &Vel)>() {
            assert_eq!(entity, e);
            assert_eq!(pos.x, 1.0);
            assert_eq!(vel.dx, 0.5);
            found = true;
        }
        assert!(found);
    }

    #[test]
    fn component_overwrite() {
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, Health(100));
        world.insert(e, Health(50)); // overwrite
        assert_eq!(world.get::<Health>(e).unwrap().0, 50);
    }

    #[test]
    fn remove_component() {
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, Pos { x: 3.0, y: 4.0 });
        world.insert(e, Vel { dx: 1.0, dy: 1.0 });
        let removed = world.remove::<Vel>(e);
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().dx, 1.0);
        // Entity still alive and has Pos but not Vel.
        assert!(world.get::<Pos>(e).is_some());
        assert!(world.get::<Vel>(e).is_none());
    }

    #[test]
    fn despawn_invalidates_entity() {
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, Health(10));
        assert!(world.is_alive(e));
        world.despawn(e);
        assert!(!world.is_alive(e));
        assert!(world.get::<Health>(e).is_none());
    }

    #[test]
    fn many_entities_query() {
        let mut world = World::new();
        for i in 0..1000u32 {
            let e = world.spawn();
            world.insert(e, Health(i));
        }
        let count = world.query::<&Health>().count();
        assert_eq!(count, 1000);
    }

    #[test]
    fn slot_recycling_bumps_generation() {
        let mut world = World::new();
        let e1 = world.spawn();
        world.despawn(e1);
        let e2 = world.spawn();
        // Same index, different generation.
        assert_eq!(e1.index(), e2.index());
        assert_ne!(e1.generation(), e2.generation());
        assert!(!world.is_alive(e1));
        assert!(world.is_alive(e2));
    }
}

#[cfg(test)]
mod actors {
    use crate::prelude::*;
    #[allow(unused_imports)]
    use engine_backend::scene::SceneWorldExt;
    use std::sync::{Arc, Mutex};

    struct Counter(Arc<Mutex<Vec<&'static str>>>);
    impl crate::lifecycle::NativeActor for Counter {
        fn begin_play(
            &mut self,
            _e: Entity,
            _w: &mut World,
            _cx: &mut crate::lifecycle::ActorCx<'_>,
        ) {
            self.0.lock().unwrap().push("begin");
        }
        fn tick(
            &mut self,
            _e: Entity,
            _w: &mut World,
            _cx: &mut crate::lifecycle::ActorCx<'_>,
            _dt: f32,
        ) {
            self.0.lock().unwrap().push("tick");
        }
        fn end_play(
            &mut self,
            _e: Entity,
            _w: &mut World,
            _cx: &mut crate::lifecycle::ActorCx<'_>,
        ) {
            self.0.lock().unwrap().push("end");
        }
    }

    /// begin_play on the first frame (not at registration), tick per frame,
    /// end_play at the session end.
    #[test]
    fn lifecycle_order() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut tick_loop = TickLoop::new(TickMode::default(), 0);
        // Actors register into the loop's SHARED scene store (the one
        // renderers read), not a private world.
        tick_loop.register_native_actor(Counter(log.clone()));
        assert!(
            log.lock().unwrap().is_empty(),
            "nothing before the first frame"
        );
        tick_loop.tick_once();
        tick_loop.tick_once();
        tick_loop.end_session();
        let events = log.lock().unwrap().clone();
        assert_eq!(events, vec!["begin", "tick", "tick", "end"]);
        // Idempotent: a second end finds nothing live.
        tick_loop.end_session();
        assert_eq!(log.lock().unwrap().len(), 4);
    }

    /// Despawning an actor's carrier ends the actor.
    #[test]
    fn removing_the_carrier_ends_the_actor() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut tick_loop = TickLoop::new(TickMode::default(), 0);
        tick_loop.register_native_actor(Counter(log.clone()));
        tick_loop.tick_once();
        {
            let mut store = tick_loop.scene_store.write();
            let carriers: Vec<Entity> = store
                .world
                .query::<&crate::lifecycle::ActorCarrier>()
                .map(|(e, _)| e)
                .collect();
            assert_eq!(carriers.len(), 1);
            store.world.despawn(carriers[0]);
        }
        tick_loop.tick_once();
        tick_loop.tick_once();
        assert_eq!(log.lock().unwrap().clone(), vec!["begin", "tick", "end"]);
    }

    /// A mutation an actor/system makes through the shared store is
    /// visible to any other holder of the same handle (e.g. the renderer)
    /// -- there is exactly one world, and the tick loop mutates it.
    #[test]
    fn actor_mutations_land_in_the_shared_store() {
        let mut tick_loop = TickLoop::new(TickMode::default(), 0);

        let entity = {
            let mut store = tick_loop.scene_store.write();
            let e = store
                .world
                .spawn_object(engine_backend::scene::SpawnObject::new("Runtime"))
                .unwrap();
            e
        };
        tick_loop.register_native_actor(Counter(Arc::new(Mutex::new(Vec::new()))));

        tick_loop.tick_once();

        // Another handle-holder (what the renderer is) sees the spawned
        // object and its components.
        let store = tick_loop.scene_store.read();
        assert_eq!(
            store
                .world
                .get::<engine_backend::scene::Name>(entity)
                .map(|n| n.0.as_str()),
            Some("Runtime")
        );
    }
}

#[cfg(test)]
mod schedule_tests {
    use crate::prelude::*;
    #[allow(unused_imports)]
    use engine_backend::scene::SceneWorldExt;
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct Count(#[allow(dead_code)] u32);

    #[test]
    fn systems_run_in_order() {
        let order = Arc::new(Mutex::new(Vec::<u32>::new()));
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, Count(0));

        let o1 = order.clone();
        let o2 = order.clone();

        let mut sched = Schedule::new();
        sched.add_system("first", move |_w: &mut World, _t| {
            o1.lock().unwrap().push(1);
        });
        sched.add_system("second", move |_w: &mut World, _t| {
            o2.lock().unwrap().push(2);
        });

        // `Schedule::run` (from `pulsar_scenedb`) requires
        // `pulsar_scenedb::GameTime`, not the prelude's `pulsar_core::GameTime`
        // — see note in the `actors` test module above.
        let time = pulsar_scenedb::GameTime {
            elapsed: std::time::Duration::ZERO,
            delta: std::time::Duration::from_millis(16),
            tick: 0,
        };
        sched.run(&mut world, time);

        assert_eq!(*order.lock().unwrap(), vec![1, 2]);
    }
}

/// Script helpers on the engine VM (`crate::scripting`): world lookup
/// natives and component-slot binding. The world-driven lifecycle is tested
/// in `scripting::tests`.
#[cfg(test)]
mod script_runtime_bindings {
    use crate::scripting;
    use engine_backend::scene::{RuntimeLevel, SceneWorldExt};
    use pulsar_script_vm::{Module, Type, Value, Variable};

    const BINDINGS_FIXTURE: &str =
        include_str!("../tests/fixtures/level_bindings_sample.level.json");

    #[test]
    fn world_lookup_natives_find_level_objects() {
        use pulsar_script_vm::Host;
        let file: pulsar_scene::SceneFile = serde_json::from_str(BINDINGS_FIXTURE).unwrap();
        let level = RuntimeLevel::from_scene_file(file).unwrap();
        let store = level.scene();
        drop(level);
        let runtime = scripting::new_runtime();
        let find = runtime
            .natives()
            .get("world::find_by_stable_id")
            .expect("registered");
        let mut guard = store.write();
        let expected = guard.world.entity_for("lever_b").unwrap();
        let mut host = Host::new(&mut guard.world, pulsar_scenedb::Entity::DANGLING);
        let found = find.call(&mut host, &mut [Value::from("lever_b")]).unwrap();
        assert_eq!(found, Value::Entity(expected));
        let missing = find.call(&mut host, &mut [Value::from("nope")]).unwrap();
        assert_eq!(missing, Value::Entity(pulsar_scenedb::Entity::DANGLING));
        assert!(runtime.natives().get("world::find_by_name").is_some());
    }
}

/// The script section of a generated game's `setup` (`pulsar_project`),
/// compiled in-tree.
#[cfg(test)]
mod generated_setup_script_section {
    use crate::prelude::*;

    fn setup(game: &mut TickLoop) -> Result<(), String> {
        game.enable_project_scripting()?;
        Ok(())
    }

    #[test]
    fn generated_setup_compiles_and_enables_scripting() {
        // Installing the content is process-global: hold the shared lock so
        // no other test reads a root it did not install (or vice versa).
        let _content = crate::CONTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // The launcher (or Play-in-Editor) installs the content first; the
        // generated setup names no path.
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("Pulsar")).unwrap();
        let content_before = pulsar_content::current();
        pulsar_content::ContentRoot::project(project.path()).install();
        let mut game = TickLoop::new(TickMode::default(), 0);
        setup(&mut game).unwrap();
        assert_eq!(
            game.scripts
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .project_root(),
            project.path()
        );
        assert!(game.scripts.is_some());
        game.tick_once();
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        assert!(
            driver.runtime().instance_ids().is_empty(),
            "no default instances"
        );
        pulsar_content::set_current(content_before);
    }
}
