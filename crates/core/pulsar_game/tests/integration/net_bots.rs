//! Headless players over a bad link: they join, follow moving objects while
//! some are destroyed, leave, and end with exactly what the server has.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use pulsar_core::TickMode;
use pulsar_game::net::Bot;
use pulsar_game::tick::TickLoop;
use pulsar_net::game::{bind, Client};
use pulsar_net::link_sim::{LinkQuality, LinkSim};
use pulsar_net::player::PlayerKey;
use pulsar_scenedb::Entity;

const BOTS: usize = 8;
const OBJECTS: usize = 200;
/// The default position step (2 mm), plus rounding of the comparison.
const STEP: f64 = 0.0021;

fn place(index: usize, round: usize) -> TransformValue {
    let (i, r) = (index as f64, round as f64);
    TransformValue {
        position: [
            i * 0.7 - 70.0 + r * 0.05,
            0.0,
            (i * 0.37 + r * 0.02).sin() * 60.0,
        ],
        ..TransformValue::default()
    }
}

fn server() -> (TickLoop, Vec<Entity>) {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let dt = Duration::from_millis(16);
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 1);
    let objects = (0..OBJECTS)
        .map(|index| {
            let object = SpawnObject::new("Mover")
                .with_id(format!("mover{index}"))
                .with_transform(place(index, 0));
            let spawned = game.scene_store.write().world.spawn_object(object);
            let entity = spawned.expect("a fresh id");
            game.replicate(entity);
            entity
        })
        .collect();
    (game, objects)
}

fn join(server: std::net::SocketAddr, seed: u64) -> Bot {
    let quality = LinkQuality {
        loss: 0.05,
        latency: Duration::from_millis(20),
        jitter: Duration::from_millis(10),
        // Every fourth one has a slow line.
        bytes_per_s: if seed % 4 == 1 { 15_000 } else { 0 },
        queue: Duration::from_millis(400),
    };
    let socket = bind(([127, 0, 0, 1], 0).into()).expect("a free port");
    let link = LinkSim::new(socket, quality, seed);
    let client = Client::new(Box::new(link), server, None, 10_000_000).expect("a handshake");
    Bot::new(client, PlayerKey::new().expect("entropy").0)
}

/// Whether `bot` has exactly the objects of `round`, without the first
/// `destroyed`.
fn right(bot: &Bot, round: usize, destroyed: usize) -> bool {
    let seen: HashMap<&str, [f64; 3]> = bot.objects().map(|s| (s.id, s.position)).collect();
    seen.len() == OBJECTS - destroyed
        && (destroyed..OBJECTS).all(|index| {
            let at = place(index, round).position;
            seen.get(format!("mover{index}").as_str())
                .is_some_and(|seen| (0..3).all(|axis| (seen[axis] - at[axis]).abs() <= STEP))
        })
}

fn run_until(
    game: &mut TickLoop,
    bots: &mut [Bot],
    clock: Instant,
    what: &str,
    mut done: impl FnMut(&TickLoop, &[Bot]) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(game, bots) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        game.tick_once();
        for bot in bots.iter_mut() {
            bot.tick(clock.elapsed().as_micros() as u64);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn bots_on_a_bad_link_end_with_what_the_server_has() {
    let (mut game, objects) = server();
    let address = game
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens");
    let clock = Instant::now();
    let mut bots: Vec<Bot> = (0..BOTS as u64).map(|seed| join(address, seed)).collect();
    run_until(
        &mut game,
        &mut bots,
        clock,
        "everyone sees the start",
        |_, b| b.iter().all(|bot| right(bot, 0, 0)),
    );

    for round in 1..=60 {
        {
            let mut store = game.scene_store.write();
            for (index, &entity) in objects.iter().enumerate() {
                match store.world.get_mut::<Transform>(entity) {
                    Some(mut transform) => *transform.get_mut() = place(index, round),
                    None => assert!(index < round, "only the destroyed are gone"),
                }
            }
            if round <= 10 {
                store.world.despawn_tree(objects[round - 1]);
            }
        }
        game.tick_once();
        for bot in &mut bots {
            bot.tick(clock.elapsed().as_micros() as u64);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    run_until(
        &mut game,
        &mut bots,
        clock,
        "everyone sees the end",
        |_, b| b.iter().all(|bot| right(bot, 60, 10)),
    );

    let stats = game.server_stats().expect("a server");
    assert!(stats.sends > 0 && stats.traffic.sent_bytes > 0);
    assert!(stats.traffic.received > 0);

    // One looks away: everything there is hidden from it, and from no other.
    bots[0].look_from([5000.0, 0.0, 0.0]);
    run_until(
        &mut game,
        &mut bots,
        clock,
        "the far one sees nothing",
        |_, b| b[0].objects().next().is_none(),
    );
    assert!(right(&bots[1], 60, 10));

    bots[0].leave(clock.elapsed().as_micros() as u64);
    run_until(&mut game, &mut bots, clock, "the leaver is gone", |g, _| {
        g.net_status().peers == BOTS - 1
    });
}
