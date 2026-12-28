//! The gate of `docs/public/docs/engine-dev/multiplayer/multiplayer-game.md`: a server moves 100
//! objects and two headless clients over loopback see them, within the
//! quantisation step.

use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use pulsar_core::TickMode;
use pulsar_game::net::NetRole;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;

const OBJECTS: usize = 100;
/// The default position step (2 mm), plus rounding of the comparison.
const STEP: f64 = 0.002;

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    TickLoop::new(
        TickMode::Fixed {
            dt: Duration::from_millis(16),
        },
        1,
    )
}

fn spawn(game: &mut TickLoop, id: &str, position: [f64; 3]) -> Entity {
    let entity = game
        .scene_store
        .write()
        .world
        .spawn_object(
            SpawnObject::new("Mover")
                .with_id(id)
                .with_transform(TransformValue {
                    position,
                    ..TransformValue::default()
                }),
        )
        .expect("a fresh id");
    game.replicate(entity);
    entity
}

fn position(game: &TickLoop, id: &str) -> Option<[f64; 3]> {
    let store = game.scene_store.read();
    let entity = store.world.entity_for(id)?;
    store
        .world
        .get::<Transform>(entity)
        .map(|t| t.load().position)
}

fn place(i: usize, round: usize) -> [f64; 3] {
    let i = i as f64;
    [
        i * 0.5 - 25.0 + round as f64 * 0.013,
        (i * 0.31).sin(),
        round as f64 * 0.007 - i * 0.2,
    ]
}

fn run_until(games: &mut [TickLoop], what: &str, mut done: impl FnMut(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        for game in games.iter_mut() {
            game.tick_once();
        }
        if done(games) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn mirrored(client: &TickLoop, round: usize) -> bool {
    (0..OBJECTS).all(|i| {
        position(client, &format!("mover{i}"))
            .is_some_and(|p| (0..3).all(|a| (p[a] - place(i, round)[a]).abs() <= STEP))
    })
}

#[test]
fn two_clients_follow_a_hundred_moving_objects() {
    let mut server = game();
    let bound = server
        .host(([127, 0, 0, 1], 0).into(), Some("pw"))
        .expect("listens");
    let movers: Vec<Entity> = (0..OBJECTS)
        .map(|i| spawn(&mut server, &format!("mover{i}"), place(i, 0)))
        .collect();
    let far = spawn(&mut server, "far", [5000.0, 0.0, 0.0]);

    let mut games = vec![server, game(), game()];
    for client in &mut games[1..] {
        client
            .connect(&bound.to_string(), Some("pw"))
            .expect("connects");
        assert_eq!(client.net_role(), NetRole::Client);
        assert!(!client.net_role().has_authority());
    }
    run_until(&mut games, "both clients mirror the objects", |g| {
        mirrored(&g[1], 0) && mirrored(&g[2], 0)
    });
    assert_eq!(games[0].net_status().peers, 2);
    assert!(
        position(&games[1], "far").is_none(),
        "out of the relevance radius"
    );

    for round in 1..=60 {
        {
            let mut store = games[0].scene_store.write();
            for (i, &entity) in movers.iter().enumerate() {
                let mut transform = store.world.get_mut::<Transform>(entity).expect("alive");
                transform.get_mut().position = place(i, round);
            }
        }
        for game in &mut games {
            game.tick_once();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    run_until(&mut games, "both clients reach the final positions", |g| {
        mirrored(&g[1], 60) && mirrored(&g[2], 60)
    });

    // A client's own change does not stick.
    {
        let mut store = games[1].scene_store.write();
        let entity = store.world.entity_for("mover0").expect("mirrored");
        store
            .world
            .get_mut::<Transform>(entity)
            .expect("alive")
            .get_mut()
            .position = [9.0; 3];
    }
    run_until(&mut games, "the server's state wins", |g| {
        mirrored(&g[1], 60)
    });

    // Walking out of range hides an object; destroying removes it.
    {
        let mut store = games[0].scene_store.write();
        store
            .world
            .get_mut::<Transform>(movers[1])
            .expect("alive")
            .get_mut()
            .position = [9000.0, 0.0, 0.0];
        store.world.despawn_tree(movers[0]);
        store
            .world
            .get_mut::<Transform>(far)
            .expect("alive")
            .get_mut()
            .position = [1.0, 2.0, 3.0];
    }
    run_until(&mut games, "despawn, hide and reveal arrive", |g| {
        g[1..].iter().all(|c| {
            position(c, "mover0").is_none()
                && position(c, "mover1").is_none()
                && position(c, "far").is_some()
        })
    });

    // A late joiner gets the world as it is now.
    let mut late = game();
    late.connect(&bound.to_string(), Some("pw"))
        .expect("connects");
    games.push(late);
    run_until(&mut games, "a late joiner", |g| {
        position(&g[3], "far").is_some() && position(&g[3], "mover2").is_some()
    });
    assert!(position(&games[3], "mover0").is_none());

    games[3].end_session();
    run_until(&mut games[..3], "the server drops the leaver", |g| {
        g[0].net_status().peers == 2
    });
}
