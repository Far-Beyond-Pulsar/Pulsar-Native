use super::*;
use engine_backend::scene::level_streaming::StreamingClassRegistration;
use engine_class_derive::{engine_class, register_world_component};

#[test]
fn level_names_are_relative_to_the_content() {
    let root = Path::new("C:/Games/My Game");
    for given in [
        "scene/a.level",
        "./scene/a.level",
        "scene\\a.level",
        "C:\\Games\\My Game\\scene\\a.level",
    ] {
        assert_eq!(
            level_name(root, given).as_deref(),
            Ok("scene/a.level"),
            "{given}"
        );
    }
    assert!(level_name(root, "").is_err());
    assert!(level_name(root, "../other/a.level").is_err());
    assert!(level_name(root, "D:/elsewhere/a.level").is_err());
}

/// Streams, `radius` around its object.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct LevelFlowStreamed {
    #[property]
    pub radius: f32,
}

#[register_world_component]
impl LevelFlowStreamed {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_flow_test",
        class_name: "LevelFlowStreamed",
        reach: |value| Some(value.downcast_ref::<LevelFlowStreamed>()?.radius),
    }
}

fn in_world(game: &TickLoop, id: &str) -> bool {
    let store = game.scene_store.read();
    engine_backend::scene::script_ref_bridge::entity_with_stable_id(&store.world, id).is_some()
}

/// A requested level streams around the camera while the game ticks, and
/// the next level takes over whole.
#[test]
fn a_requested_level_streams_around_the_viewer() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    let level = |name: &str, streams: bool| {
        let objects: Vec<_> = (0..100)
            .map(|n| {
                serde_json::json!({
                    "id": format!("{name}{n}"), "name": "Block", "object_type": "Empty",
                    "transform": {
                        "position": [f64::from(n) * 10.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
                    },
                    "visible": true, "locked": false, "props": {},
                    "component_instances":
                        [{"class_name": "LevelFlowStreamed", "data": {"radius": 1.0}}],
                })
            })
            .collect();
        let json = serde_json::json!({
            "version": "2.3", "objects": objects, "components": {}, "metadata": {},
            "world_settings": {
                "level_streaming": streams,
                "streaming_cell_size": 10.0,
                "streaming_load_range": 100.0
            },
        });
        std::fs::write(
            project.path().join(format!("{name}.level")),
            json.to_string(),
        )
        .unwrap();
    };
    level("a", true);
    level("b", false);

    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.tick_once();
    let loaded = game.current_level().map(str::to_owned);
    let start = (in_world(&game, "a0"), in_world(&game, "a90"));
    let out = game.level_streaming().map(|streaming| {
        (
            streaming.is_streamed_out("a0"),
            streaming.is_streamed_out("a90"),
        )
    });

    engine_backend::scene::set_asset_focus(&game.scene_store, [900.0, 0.0, 0.0]);
    game.tick_once();
    let there = (in_world(&game, "a0"), in_world(&game, "a90"));

    game.request_level("b.level");
    game.tick_once();
    let next = (
        in_world(&game, "a90"),
        in_world(&game, "b0"),
        in_world(&game, "b90"),
        game.level_streaming().is_some(),
    );
    // Nothing of the first level comes back.
    engine_backend::scene::set_asset_focus(&game.scene_store, [0.0; 3]);
    game.tick_once();
    let ghost = in_world(&game, "a0");
    pulsar_content::set_current(before);

    assert_eq!(loaded.as_deref(), Some("a.level"));
    assert_eq!(start, (true, false), "around the start");
    assert_eq!(out, Some((false, true)), "absent because its cell is out");
    assert_eq!(there, (false, true), "around the camera");
    assert_eq!(next, (false, true, true, false), "the next level is whole");
    assert!(!ghost);
}
