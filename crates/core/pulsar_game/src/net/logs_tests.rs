//! Every player ends up with what a component's log has, whenever they join.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use engine_class_derive::{engine_class, register_world_component};
use pulsar_class::replication::{has_authority, ReplicatedLogRegistration, Told, MAX_PIECE};
use pulsar_content::ContentRoot;
use pulsar_scenedb::{Entity, World};

use super::tests::{game, run_until, write_level};
use crate::tick::TickLoop;

/// Writes down numbers, in order.
#[engine_class(category = "Test", default, clone, debug, serialize, deserialize)]
struct Diary {
    #[property]
    pub enabled: bool,
    pub lines: Vec<u32>,
}

#[register_world_component]
impl Diary {}

fn news(world: &World, told: &mut Told, say: &mut dyn FnMut(Entity, Vec<u8>)) {
    let told = told.get_or_insert_with(|| Box::new(HashMap::<Entity, usize>::new()));
    let Some(told) = told.downcast_mut::<HashMap<Entity, usize>>() else {
        return;
    };
    for (entity, diary) in world.query::<&Diary>() {
        let told = told.entry(entity).or_default();
        for lines in diary.lines[*told..].chunks(MAX_PIECE / 4) {
            say(entity, lines.iter().flat_map(|n| n.to_le_bytes()).collect());
        }
        *told = diary.lines.len();
    }
}

fn hear(world: &mut World, entity: Entity, piece: &[u8]) -> Result<(), String> {
    assert!(!has_authority(world), "only players are told");
    let mut diary = world.get_mut::<Diary>(entity).ok_or("no diary")?;
    let lines = piece.as_chunks::<4>().0;
    diary
        .lines
        .extend(lines.iter().map(|n| u32::from_le_bytes(*n)));
    Ok(())
}

pulsar_reflection::inventory::submit! {
    ReplicatedLogRegistration {
        origin: pulsar_plugins::engine_origin!(),
        class: "Diary",
        news,
        hear,
    }
}

fn write(game: &TickLoop, object: &str, lines: impl IntoIterator<Item = u32>) {
    let mut store = game.scene_store.write_traced();
    let object = store.world.entity_for(object).expect("in the level");
    let known = pulsar_scene_model::attachments::instances(&store.world, object);
    let diary = known.first().copied().unwrap_or_else(|| {
        pulsar_world_registry::attach_value(&mut store.world, object, Diary::default())
            .expect("a component")
    });
    let mut diary = store.world.get_mut::<Diary>(diary).expect("a diary");
    diary.lines.extend(lines);
}

fn lines(game: &TickLoop, object: &str) -> Vec<u32> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let object = world.entity_for(object);
    let known = object.map(|o| pulsar_scene_model::attachments::instances(world, o));
    let diary = known.and_then(|known| world.get::<Diary>(*known.first()?));
    diary.map(|diary| diary.lines.clone()).unwrap_or_default()
}

#[test]
fn who_joins_late_has_all_of_a_log_and_of_this_level_only() {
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
    write(&server, "door", 0..3);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let in_level = |level: &'static str| {
        move |g: &[TickLoop]| g.iter().all(|game| game.current_level() == Some(level))
    };
    let mut games = vec![server, join()];
    run_until(
        &mut games,
        "the player loads the level",
        in_level("a.level"),
    );

    // What comes before the component is here waits for it, in order.
    write(&games[0], "door", 3..5);
    let until = Instant::now() + Duration::from_millis(300);
    run_until(&mut games, "a while", |_| Instant::now() > until);
    write(&games[1], "door", []);
    write(&games[0], "lamp", [7]);
    run_until(&mut games, "the player has the log", |g| {
        lines(&g[1], "door") == [0, 1, 2, 3, 4]
    });

    // Far more than one message holds, or than is sent at once.
    write(&games[0], "door", 5..400_000);
    games.push(join());
    run_until(&mut games, "someone joins late", in_level("a.level"));
    write(&games[2], "door", []);
    write(&games[2], "lamp", []);
    run_until(&mut games, "everyone has all of it", |g| {
        g[1..]
            .iter()
            .all(|player| lines(player, "door").len() >= 400_000)
    });
    assert!(lines(&games[1], "door").into_iter().eq(0..400_000));
    assert!(lines(&games[2], "door").into_iter().eq(0..400_000));
    assert_eq!(lines(&games[2], "lamp"), [7], "each object has its own");

    // Another level has other logs.
    games[0].request_level("b.level");
    games[0].tick_once();
    write(&games[0], "door", [1]);
    run_until(
        &mut games,
        "everyone is in the next level",
        in_level("b.level"),
    );
    for player in &games[1..] {
        write(player, "door", []);
    }
    run_until(&mut games, "they have the log of that one", |g| {
        g[1..]
            .iter()
            .all(|player| !lines(player, "door").is_empty())
    });
    assert!(games[1..].iter().all(|g| lines(g, "door") == [1]));
    pulsar_content::set_current(before);
}
