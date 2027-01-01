#[cfg(test)]
mod actors {
    use crate::prelude::*;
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
}

/// Script helpers on the engine VM (`crate::scripting`): world lookup
/// natives and component-slot binding. The world-driven lifecycle is tested
/// in `scripting::tests`.
#[cfg(test)]
mod script_runtime_bindings {
    use crate::scripting;
    use engine_backend::scene::{RuntimeLevel, SceneWorldExt};
    use pulsar_script_vm::Value;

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
