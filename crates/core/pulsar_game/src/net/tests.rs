//! What a change of level is to the players, with real level files.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt;
use pulsar_content::ContentRoot;
use pulsar_scene_model::Transform;
use pulsar_scenedb::Entity;

use crate::tick::TickLoop;

/// A level with a door and a lamp, both at `x`.
fn write_level(project: &std::path::Path, name: &str, x: f64) {
    let object = |id: &str| {
        serde_json::json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": {
                "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
            },
            "visible": true, "locked": false, "props": {}, "component_instances": [],
        })
    };
    let level = serde_json::json!({
        "version": "2.3", "objects": [object("door"), object("lamp")],
        "components": {}, "metadata": {},
    });
    engine_fs::virtual_fs::write_file(&project.join(name), level.to_string().as_bytes())
        .expect("a level file");
}

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game
}

fn entity(game: &TickLoop, id: &str) -> Option<Entity> {
    game.scene_store.read_traced().world.entity_for(id)
}

fn x(game: &TickLoop, id: &str) -> Option<f64> {
    let entity = entity(game, id)?;
    let store = game.scene_store.read_traced();
    let transform = store.world.get::<Transform>(entity)?;
    Some(pulsar_scenedb::SharedCell::load(transform).position[0])
}

fn replicate_all(game: &mut TickLoop) {
    for id in ["door", "lamp"] {
        let entity = entity(game, id).expect("the level has it");
        game.replicate(entity);
    }
}

fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        for game in games.iter_mut() {
            game.tick_once();
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn players_follow_the_server_to_another_level() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 10.0);
    write_level(project.path(), "b.level", 20.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    replicate_all(&mut server);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let mut games = vec![server, join()];
    run_until(&mut games, "the player loads the level", |g| {
        g[1].current_level() == Some("a.level") && g[1].net_status().objects == 2
    });

    // Destroying a level's object removes the one the player loaded itself,
    // and the one of a player who joins later.
    let door = entity(&games[0], "door").expect("there");
    games[0].scene_store.write_traced().world.despawn_tree(door);
    run_until(&mut games, "the door goes", |g| x(&g[1], "door").is_none());
    games.push(join());
    run_until(&mut games, "a late player", |g| {
        g[2].net_status().objects == 1 && x(&g[2], "door").is_none()
    });

    // The next level has a door again, and it is that level's.
    games[0].request_level("b.level");
    games[0].tick_once();
    replicate_all(&mut games[0]);
    run_until(&mut games, "everyone is in the next level", |g| {
        g[1..].iter().all(|player| {
            player.current_level() == Some("b.level")
                && player.net_status().objects == 2
                && x(player, "door") == Some(20.0)
        })
    });
    {
        let door = entity(&games[0], "door").expect("there");
        let mut store = games[0].scene_store.write_traced();
        let mut transform = store.world.get_mut::<Transform>(door).expect("alive");
        transform.get_mut().position[0] = 24.0;
    }
    run_until(&mut games, "the door moves", |g| {
        g[1..].iter().all(|player| x(player, "door") == Some(24.0))
    });
    pulsar_content::set_current(before);
}
