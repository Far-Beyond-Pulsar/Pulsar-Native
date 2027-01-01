//! Players of a server: what they control, what is theirs, and what they call
//! on each other's machines.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt;
use pulsar_class::replication::{identity_of, owner_of, set_owner, PlayerId};
use pulsar_scene_model::helm::Helm;
use pulsar_scene_model::piloted::{Ask, Held, Piloted};
use pulsar_scenedb::Entity;
use pulsar_script_vm::{Module, ModuleBuilder, NativeRegistry, ReplicateTo, RunsOn, Type, Value};
use pulsar_traits::builtin::{PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE};

use super::protocol::{Call, ClientMessage};
use crate::tick::TickLoop;

use crate::scripting::test_fixtures as fixtures;

const BUTTON: (&str, &str) = ("Button-guid", "Button");

/// Events that each remember their argument, and a `secret` for the owner.
fn button() -> Module {
    let natives = NativeRegistry::new();
    let mut module = ModuleBuilder::new("Button", &natives);
    let secret = module
        .add_variable("secret", Type::Int, None, None)
        .expect("new");
    module.replicate_variable(secret, ReplicateTo::Owner);
    let events = [
        ("ask", "asked", RunsOn::Server, true),
        ("tell", "told", RunsOn::Owner, true),
        ("shout", "shouted", RunsOn::Everyone, false),
    ];
    for (event, variable, runs_on, reliable) in events {
        let variable = module
            .add_variable(variable, Type::Int, None, None)
            .expect("new");
        let function = module
            .declare_function(event, vec![Type::Int], Type::Unit, true)
            .expect("new");
        let mut f = module.begin_function(function);
        let opened = module.open_remote(&mut f, function, runs_on, reliable);
        opened.expect("registers");
        let argument = f.param_reg(0);
        module
            .store_var(&mut f, variable, argument)
            .expect("an int");
        f.ret(None);
        module.finish_function(function, f).expect("whole");
    }
    let turned = module
        .add_variable("turned", Type::Float, None, None)
        .expect("new");
    let turn = module
        .declare_function("turn", vec![Type::Float], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(turn);
    let opened = module.open_remote(&mut f, turn, RunsOn::Server, true);
    opened.expect("registers");
    let argument = f.param_reg(0);
    module
        .store_var(&mut f, turned, argument)
        .expect("a number");
    f.ret(None);
    module.finish_function(turn, f).expect("whole");
    module.finish().expect("a module")
}

fn project() -> tempfile::TempDir {
    let project = fixtures::role_project();
    fixtures::write_class(project.path(), BUTTON.1, BUTTON.0, Some(button()), None);
    project
}

fn start(root: &Path) -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let level = fixtures::level(root, &[("button", None, Some(BUTTON))]);
    let (mut game, _) = fixtures::standalone(root, &level);
    game.set_world_roles(fixtures::all_roles());
    game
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

/// A moment for what must not happen.
fn wait(games: &mut [TickLoop]) {
    let until = Instant::now() + Duration::from_millis(300);
    run_until(games, "a moment", |_| Instant::now() > until);
}

fn role(game: &TickLoop, role: &str, player: PlayerId) -> Option<Entity> {
    let driver = game.scripts.as_ref()?.lock().ok()?;
    driver.role_of(role, Some(player))
}

fn pawn(game: &TickLoop) -> Option<Entity> {
    game.scripts.as_ref()?.lock().ok()?.possessed_pawn()
}

fn count(game: &TickLoop, class: &str) -> usize {
    let store = game.scene_store.read_traced();
    let instances = store.world.query::<&pulsar_class::ClassInstance>();
    instances.filter(|(_, i)| i.class_name == class).count()
}

fn id(game: &TickLoop, entity: Entity) -> Option<String> {
    let store = game.scene_store.read_traced();
    Some(store.world.stable_id_of(entity)?.to_owned())
}

fn the_button(game: &TickLoop) -> Entity {
    let store = game.scene_store.read_traced();
    store.world.entity_for("button").expect("in the level")
}

fn value(game: &TickLoop, name: &str) -> i64 {
    let entity = the_button(game);
    let driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
    let instance = driver.instance_of(entity).expect("it runs");
    let value = driver.runtime().variable(instance, name).cloned();
    value.and_then(|value| value.as_int()).expect("an int")
}

fn call(game: &TickLoop, function: &str, argument: i64) {
    let entity = the_button(game);
    let mut store = game.scene_store.write_traced();
    let mut driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
    driver.call_now(&mut store.world, entity, function, &[Value::Int(argument)]);
}

fn give(game: &TickLoop, player: Option<PlayerId>) {
    let entity = the_button(game);
    set_owner(&mut game.scene_store.write_traced().world, entity, player);
}

/// A server, whose own player is 0, and players 1 and 2.
fn session(project: &Path) -> Vec<TickLoop> {
    let mut server = start(project);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    for player in 1..3 {
        let mut client = start(project);
        client.connect(&address, None).expect("connects");
        games.push(client);
        run_until(&mut games, "a player joins", |g| {
            g.last().is_some_and(|game| pawn(game).is_some())
                && role(&g[0], PLAYER_CHARACTER_ROLE, player).is_some()
        });
    }
    games
}

#[test]
fn everyone_who_joins_controls_a_character() {
    let project = project();
    let mut games = session(project.path());
    run_until(&mut games, "everyone sees everyone", |g| {
        g.iter().all(|game| count(game, "Hero") == 3)
    });
    for player in 1..3 {
        let game = &games[player];
        let player = player as PlayerId;
        let theirs = role(&games[0], PLAYER_CHARACTER_ROLE, player).expect("spawned");
        let pad = role(&games[0], PLAYER_CONTROLLER_ROLE, player).expect("spawned");
        let mine = pawn(game).expect("possessed");
        assert_eq!(id(game, mine), id(&games[0], theirs), "the same object");
        let my_pad = role(game, PLAYER_CONTROLLER_ROLE, player).expect("adopted");
        assert_eq!(id(game, my_pad), id(&games[0], pad));
        let world = &game.scene_store.read_traced().world;
        assert_eq!(owner_of(world, mine), Some(player));
        assert_eq!(owner_of(world, my_pad), Some(player));
        assert_eq!(count(game, "Pad"), 1, "no one else's controller");
        assert_eq!(count(game, "Mode"), 0);
    }
    // Nobody stands inside another.
    let places: Vec<[f64; 3]> = (0..3)
        .map(|player| {
            let pawn = role(&games[0], PLAYER_CHARACTER_ROLE, player).expect("spawned");
            let store = games[0].scene_store.read_traced();
            let transform = store.world.get::<pulsar_scene_model::Transform>(pawn);
            pulsar_scenedb::SharedCell::load(transform.expect("it has one")).position
        })
        .collect();
    assert!(places[0] != places[1] && places[1] != places[2] && places[0] != places[2]);

    // What a save of the server's level leaves out.
    let left_out = {
        let store = games[0].scene_store.read_traced();
        let driver = games[0]
            .scripts
            .as_ref()
            .expect("scripts")
            .lock()
            .expect("ok");
        driver.remote_player_objects(&store.world)
    };
    let theirs = |player| {
        [PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE]
            .map(|id| left_out.contains(&role(&games[0], id, player).expect("spawned")))
    };
    assert_eq!(
        [theirs(0), theirs(1), theirs(2)],
        [[false; 2], [true; 2], [true; 2]]
    );

    // A player leaves: their objects go, for everyone.
    let mut left = games.pop().expect("the last one");
    left.end_net();
    run_until(&mut games, "the player is gone", |g| {
        g.iter().all(|game| count(game, "Hero") == 2) && count(&g[0], "Pad") == 2
    });
    assert_eq!(role(&games[0], PLAYER_CHARACTER_ROLE, 2), None);
}

/// What `game` knows `player` by.
fn identity(game: &TickLoop, player: PlayerId) -> Option<String> {
    let store = game.scene_store.read_traced();
    identity_of(&store.world, player).map(str::to_owned)
}

#[test]
fn a_player_who_comes_back_is_the_same_one() {
    let project = project();
    let homes: [_; 3] = std::array::from_fn(|_| tempfile::tempdir().expect("a folder"));
    let mut server = start(project.path());
    server.set_save_dir(homes[0].path());
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    let mut join = |home: usize, number: PlayerId| {
        let mut client = start(project.path());
        client.set_save_dir(homes[home].path());
        client.connect(&address, None).expect("connects");
        games.push(client);
        run_until(&mut games, "the server knows the player", |g| {
            identity(&g[0], number).is_some() && identity(&g[1], number).is_some()
        });
        let known = identity(&games[0], number);
        assert_eq!(identity(&games[1], number), known, "both say the same");
        assert_ne!(identity(&games[0], 0), known, "the host is someone else");
        assert_eq!(identity(&games[1], 0), None, "others are not told");
        run_until(&mut games, "they have a character", |g| {
            pawn(&g[1]).is_some()
        });
        let mine = pawn(&games[1]).expect("possessed");
        let character = id(&games[1], mine).expect("an object");
        games.pop().expect("the player").end_net();
        run_until(&mut games, "the player is forgotten", |g| {
            identity(&g[0], number).is_none()
        });
        (known, character)
    };
    let first = join(1, 1);
    let other = join(2, 2);
    let again = join(1, 3);
    // And has the same character.
    assert_eq!(first, again);
    assert_ne!(first.0, other.0);
    assert_ne!(first.1, other.1);
}

#[test]
fn whoever_plays_twice_plays_once() {
    let project = project();
    let homes: [_; 2] = std::array::from_fn(|_| tempfile::tempdir().expect("a folder"));
    let mut server = start(project.path());
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    let join = |games: &mut Vec<TickLoop>, home: usize, player: PlayerId| {
        let mut client = start(project.path());
        client.set_save_dir(homes[home].path());
        client.connect(&address, None).expect("connects");
        games.push(client);
        run_until(games, "they play", |g| {
            g.last().is_some_and(|game| pawn(game).is_some())
                && role(&g[0], PLAYER_CHARACTER_ROLE, player).is_some()
        });
        let game = games.last().expect("the player");
        id(game, pawn(game).expect("possessed"))
    };
    let before = join(&mut games, 0, 1);
    // The same player from another computer, while the first one still plays.
    let key = |home: usize| homes[home].path().join("player.key");
    std::fs::copy(key(0), key(1)).expect("copies");
    assert_eq!(join(&mut games, 1, 2), before, "the same character");
    run_until(&mut games, "the first one is out", |g| {
        g[0].net_status().peers == 1 && role(&g[0], PLAYER_CHARACTER_ROLE, 1).is_none()
    });
    assert_eq!(count(&games[0], "Hero"), 2);
}

/// A player whose game speaks an older protocol than the server is turned
/// away, and told why.
#[test]
fn a_player_of_an_older_build_is_told_of_it() {
    let project = project();
    let mut games = session(project.path());
    let super::Side::Client(client) = &mut games[2].net.as_mut().expect("joined").side else {
        panic!("a client");
    };
    client.forge(&ClientMessage::Player {
        protocol: super::protocol::PROTOCOL - 1,
        proof: Vec::new(),
    });
    run_until(&mut games, "it is turned away", |g| {
        let side = g[2].net.as_deref().map(|net| &net.side);
        let Some(super::Side::Client(client)) = side else {
            return false;
        };
        client.gone() == Some(super::failure::OTHER_VERSION)
    });
    run_until(&mut games, "the server lets it go", |g| {
        g[0].net_status().peers == 1
    });
}

#[test]
fn a_player_cannot_become_another_one() {
    let project = project();
    let mut games = session(project.path());
    let honest = identity(&games[0], 1);
    // One that holds, but of another connection.
    let (stolen, _) = pulsar_net::player::PlayerKey::new().expect("entropy");
    let proof = stolen.prove(&[7; 32]).to_vec();
    let super::Side::Client(client) = &mut games[2].net.as_mut().expect("joined").side else {
        panic!("a client");
    };
    client.forge(&ClientMessage::Player {
        protocol: super::protocol::PROTOCOL,
        proof,
    });
    run_until(&mut games, "it is turned away", |g| {
        identity(&g[0], 2).is_none() && g[0].net_status().peers == 1
    });
    assert_eq!(identity(&games[0], 1), honest);
}

#[test]
fn a_player_who_is_removed_is_told_why_and_a_refused_one_stays_out() {
    use super::door::Command;

    let project = project();
    let list = project.path().join("refused.json");
    let home = tempfile::tempdir().expect("a folder");
    let listen = |list: &Path| {
        let mut server = start(project.path());
        server.set_refused_players(list);
        let local = ([127, 0, 0, 1], 0).into();
        let address = server.serve(local, None, None).expect("listens");
        (server, address.to_string())
    };
    let join = |games: &mut Vec<TickLoop>, address: &str| {
        games.truncate(1);
        let mut client = start(project.path());
        client.set_save_dir(home.path());
        client.connect(address, None).expect("connects");
        games.push(client);
    };
    let out = |game: &TickLoop| match game.net.as_deref().map(|net| &net.side) {
        Some(super::Side::Client(client)) => client.gone().map(str::to_owned),
        _ => None,
    };
    let plays = |g: &[TickLoop]| pawn(&g[1]).is_some() && g[0].net_status().peers == 1;
    let (server, address) = listen(&list);
    let mut games = vec![server];

    join(&mut games, &address);
    run_until(&mut games, "she plays", plays);
    let ann = identity(&games[0], 1).expect("known");
    assert!(games[0].remove_player(7, "", false).is_err(), "nobody");
    assert!(games[1].remove_player(1, "", false).is_err(), "no server");
    let removed = games[0].remove_player(1, "The match is over", false);
    assert_eq!(removed, Ok(()));
    run_until(&mut games, "she is out", |g| out(&g[1]).is_some());
    assert_eq!(out(&games[1]).as_deref(), Some("The match is over"));
    run_until(&mut games, "her character is gone", |g| {
        role(&g[0], PLAYER_CHARACTER_ROLE, 1).is_none() && g[0].net_status().peers == 0
    });

    join(&mut games, &address);
    run_until(&mut games, "she plays again", plays);
    let who = games[0].obey_host(Command::Players).expect("a server");
    assert!(who.contains(&format!("2 {ann}")), "{who}");
    games[0].remove_player(2, "Cheating", true).expect("plays");
    for _ in 0..2 {
        run_until(&mut games, "she is refused", |g| out(&g[1]).is_some());
        assert_eq!(out(&games[1]).as_deref(), Some("Cheating"));
        join(&mut games, &address);
    }

    // The next server knows it too, until she is let in again.
    drop(games);
    let (server, address) = listen(&list);
    let mut games = vec![server];
    join(&mut games, &address);
    run_until(&mut games, "she is refused still", |g| out(&g[1]).is_some());
    let allow = Command::read(&format!("allow {ann}")).expect("a line");
    games[0].obey_host(allow).expect("she was refused");
    join(&mut games, &address);
    run_until(&mut games, "she may play", plays);

    // By a person who writes the file while she plays.
    std::fs::write(&list, format!(r#"{{ "{ann}": "Spam" }}"#)).expect("writes");
    run_until(&mut games, "she is out again", |g| out(&g[1]).is_some());
    assert_eq!(out(&games[1]).as_deref(), Some("Spam"));
}

#[test]
fn a_new_character_is_controlled_again() {
    let project = project();
    let mut games = session(project.path());
    let before = pawn(&games[1]).expect("possessed");
    {
        let mut driver = games[0].scripts.as_ref().expect("scripts").lock();
        let driver = driver.as_mut().expect("ok");
        driver.respawn_now(&mut games[0].scene_store.write_traced().world, 1);
    }
    run_until(&mut games, "the new character", |g| {
        pawn(&g[1]).is_some_and(|pawn| pawn != before) && count(&g[1], "Hero") == 3
    });
    let theirs = role(&games[0], PLAYER_CHARACTER_ROLE, 1).expect("spawned");
    let mine = pawn(&games[1]).expect("possessed");
    assert_eq!(id(&games[1], mine), id(&games[0], theirs));
    assert_ne!(pawn(&games[0]), Some(theirs), "the host keeps its own");
}

#[test]
fn a_players_own_spawn_point_moves_only_theirs() {
    use crate::scripting::WorldCommand;
    use engine_backend::scene::Transform;

    let project = project();
    let games = session(project.path());
    let spawn_of = |game: &TickLoop, player| {
        let entity = role(game, PLAYER_CHARACTER_ROLE, player).expect("spawned");
        let store = game.scene_store.read();
        store
            .world
            .get::<Transform>(entity)
            .expect("placed")
            .load()
            .position
    };
    let host_at = spawn_of(&games[0], 0);
    {
        let mut driver = games[0].scripts.as_ref().expect("scripts").lock();
        let driver = driver.as_mut().expect("ok");
        let mut store = games[0].scene_store.write_traced();
        let command = WorldCommand::SetPlayerSpawnPoint {
            player: 1,
            position: [20.0, 0.0, -4.0],
        };
        driver.apply_commands(&mut store.world, vec![command], &mut Default::default());
        driver.respawn_now(&mut store.world, 1);
        driver.respawn_now(&mut store.world, 0);
    }
    assert_eq!(spawn_of(&games[0], 1), [20.0, 0.0, -4.0]);
    assert_eq!(spawn_of(&games[0], 0), host_at, "the host's is the level's");
}

#[test]
fn a_call_runs_where_it_should() {
    let project = project();
    let mut games = session(project.path());

    // Nobody's object: a player cannot call the server.
    call(&games[1], "ask", 1);
    wait(&mut games);
    assert_eq!(
        [value(&games[0], "asked"), value(&games[1], "asked")],
        [0; 2]
    );

    give(&games[0], Some(1));
    {
        let entity = the_button(&games[0]);
        let mut driver = games[0].scripts.as_ref().expect("scripts").lock();
        let driver = driver.as_mut().expect("ok");
        let instance = driver.instance_of(entity).expect("it runs").to_owned();
        let set = driver
            .runtime_mut()
            .set_variable(&instance, "secret", Value::Int(7));
        set.expect("an int");
    }
    run_until(&mut games, "it is player 1's", |g| {
        value(&g[1], "secret") == 7
    });
    let own = |game: &TickLoop| owner_of(&game.scene_store.read_traced().world, the_button(game));
    run_until(&mut games, "they know", |g| own(&g[1]) == Some(1));
    assert_eq!((own(&games[2]), value(&games[2], "secret")), (None, 0));

    call(&games[1], "ask", 2);
    call(&games[0], "tell", 3);
    call(&games[0], "shout", 4);
    run_until(&mut games, "all three", |g| {
        value(&g[0], "asked") == 2
            && value(&g[1], "told") == 3
            && g.iter().all(|game| value(game, "shouted") == 4)
    });
    wait(&mut games);
    assert_eq!(
        [value(&games[1], "asked"), value(&games[2], "asked")],
        [0; 2]
    );
    assert_eq!([value(&games[0], "told"), value(&games[2], "told")], [0; 2]);
    // On a player's machine, only there.
    call(&games[2], "shout", 5);
    wait(&mut games);
    assert_eq!(
        [value(&games[2], "shouted"), value(&games[0], "shouted")],
        [5, 4]
    );

    // It changes hands, and the secret with it.
    give(&games[0], Some(2));
    run_until(&mut games, "it is player 2's", |g| {
        value(&g[2], "secret") == 7 && own(&g[2]) == Some(2) && own(&g[1]).is_none()
    });
    call(&games[1], "ask", 6);
    wait(&mut games);
    assert_eq!(value(&games[0], "asked"), 2);
}

#[test]
fn a_forged_call_is_refused() {
    let project = project();
    let mut games = session(project.path());
    let net = |game: &TickLoop, entity: Entity| {
        let driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
        (1..100).find(|net| driver.numbered(*net) == Some(entity))
    };
    let button = net(&games[0], the_button(&games[0])).expect("replicated");
    give(&games[0], Some(1));
    // A client that does not ask its own rules.
    let forge = |game: &mut TickLoop, function: u16, args: Vec<u8>| {
        let call = Call {
            net: button,
            function,
            args,
            seen: Some(f64::NAN),
        };
        let super::Side::Client(client) = &mut game.net.as_mut().expect("joined").side else {
            unreachable!("it joined");
        };
        client.forge(&ClientMessage::Call(call));
    };
    // Player 2 does not own it. (4 is 2, as it is sent.)
    forge(&mut games[2], 0, vec![4]);
    // Its owner: an event for the others, none at all, and arguments that are
    // none.
    forge(&mut games[1], 1, vec![4]);
    forge(&mut games[1], 2, vec![4]);
    forge(&mut games[1], 9, vec![4]);
    forge(&mut games[1], 0, vec![]);
    forge(&mut games[1], 0, vec![4, 4]);
    wait(&mut games);
    for name in ["asked", "told", "shouted"] {
        assert_eq!(value(&games[0], name), 0, "{name}");
    }
    forge(&mut games[1], 0, vec![4]);
    run_until(&mut games, "a real one", |g| value(&g[0], "asked") == 2);

    // No number at all, then one.
    let turned = |game: &TickLoop| {
        let entity = the_button(game);
        let driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
        let instance = driver.instance_of(entity).expect("it runs");
        let value = driver.runtime().variable(instance, "turned").cloned();
        value.and_then(|value| value.as_float()).expect("a number")
    };
    let number = |value: f32| [&[0], &value.to_le_bytes()[..]].concat();
    for value in [f32::NAN, f32::INFINITY] {
        forge(&mut games[1], 3, number(value));
        wait(&mut games);
        assert_eq!(turned(&games[0]), 0.0, "{value}");
    }
    forge(&mut games[1], 3, number(1.5));
    run_until(&mut games, "a real number", |g| turned(&g[0]) == 1.5);
}

/// What the server has `player`'s character do for the next second.
/// What the server hears a player ask of `object`.
fn steered(game: &TickLoop, object: Entity) -> Option<(PlayerId, Vec<u8>)> {
    let mut store = game.scene_store.write_traced();
    let mut helm = store.world.get_mut::<Helm>(object).expect("it has one");
    helm.take()
}

#[test]
fn only_its_owner_steers_a_thing() {
    let project = project();
    let mut games = session(project.path());
    let put = |game: &TickLoop, asks: &[u8]| {
        let button = the_button(game);
        let mut helm = Helm::default();
        helm.ask(asks);
        game.scene_store.write_traced().world.insert(button, helm);
    };
    put(&games[0], &[]);
    put(&games[1], &[1]);
    put(&games[2], &[2]);
    let button = the_button(&games[0]);
    let hear = |games: &mut Vec<TickLoop>| {
        wait(games);
        steered(&games[0], button);
        wait(games);
        steered(&games[0], button)
    };
    assert_eq!(hear(&mut games), None, "it is nobody's");
    for (owner, asks) in [(1, 1), (2, 2), (1, 1)] {
        give(&games[0], Some(owner));
        assert_eq!(hear(&mut games), Some((owner, vec![asks])));
    }
    // A player who says it is theirs is not believed.
    give(&games[2], Some(2));
    assert_eq!(hear(&mut games), Some((1, vec![1])));
    give(&games[0], None);
    assert_eq!(hear(&mut games), None);
}

fn asked_of(game: &TickLoop, player: PlayerId) -> Vec<Ask> {
    let pawn = role(game, PLAYER_CHARACTER_ROLE, player).expect("spawned");
    let mut store = game.scene_store.write_traced();
    let mut piloted = store.world.get_mut::<Piloted>(pawn).expect("controlled");
    let asks = piloted.next_asks(1.0, Ask::default());
    asks.into_iter().map(|(_, ask)| ask).collect()
}

#[test]
fn a_player_asks_only_of_their_own_character() {
    let project = project();
    let mut games = session(project.path());
    let forge = |game: &mut TickLoop, turns_later: u32, numbers: std::ops::Range<u32>| {
        let net = game.net.as_mut().expect("joined");
        let now = net.started.elapsed().as_micros() as u64;
        let super::Side::Client(client) = &mut net.side else {
            unreachable!("it joined");
        };
        let ask = Ask::new([1.0, 0.0, 0.0], 45.0, 0.0, Held::default());
        let asks: Vec<_> = numbers.map(|number| (number, ask)).collect();
        client.forge_asks(client.turn() + turns_later, &asks, now);
    };
    let east = |asks: Vec<Ask>| asks.iter().filter(|a| a.direction()[0] > 0.9).count();
    wait(&mut games);
    for player in 1..3 {
        asked_of(&games[0], player);
    }

    // For a character they do not have.
    forge(&mut games[2], 1, 1..4);
    wait(&mut games);
    assert_eq!([1, 2].map(|p| east(asked_of(&games[0], p))), [0, 0]);

    // For their own: player 2's walks, and player 1's stands.
    forge(&mut games[2], 0, 1..4);
    let mut asks = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while asks == 0 && Instant::now() < deadline {
        wait(&mut games);
        asks += east(asked_of(&games[0], 2));
        assert_eq!(east(asked_of(&games[0], 1)), 0);
    }
    assert_eq!(asks, 3);
    // Said again, they are not played again.
    forge(&mut games[2], 0, 1..4);
    wait(&mut games);
    assert_eq!(east(asked_of(&games[0], 2)), 0);
}

/// A row of a hundred lamps, 10 m apart, in a level that is split into regions.
fn street(root: &Path) {
    let lamps: Vec<_> = (0..100)
        .map(|n| {
            serde_json::json!({
                "id": format!("lamp{n}"), "name": "Lamp", "object_type": "Empty",
                "transform": {
                    "position": [f64::from(n) * 10.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
                },
                "visible": true, "locked": false,
                "props": if n >= 60 { serde_json::json!({ "layer": "east" }) } else { serde_json::json!({}) },
                "component_instances":
                    [{"class_name": "LevelFlowStreamed", "data": {"radius": 1.0}}],
            })
        })
        .collect();
    let level = serde_json::json!({
        "version": "2.3", "objects": lamps, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 10.0, "streaming_load_range": 100.0
        },
    });
    let file = root.join("street.level");
    std::fs::write(&file, level.to_string()).expect("a level file");
    fixtures::split_into_regions(&file);
}

fn has(game: &TickLoop, lamp: usize) -> bool {
    let store = game.scene_store.read_traced();
    store.world.entity_for(&format!("lamp{lamp}")).is_some()
}

fn stand(game: &TickLoop, who: Entity, x: f64) {
    let mut store = game.scene_store.write_traced();
    let transform = store.world.get_mut::<pulsar_scene_model::Transform>(who);
    transform.expect("alive").get_mut().position = [x, 0.0, 0.0];
}

/// The content of this process, for as long as this lives: a test that fails
/// leaves nothing of it to the next one.
struct Installed(Option<pulsar_content::ContentRoot>);

impl Installed {
    fn new(content: pulsar_content::ContentRoot) -> Self {
        let before = pulsar_content::current();
        pulsar_content::set_current(Some(content));
        Self(before)
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        pulsar_content::set_current(self.0.take());
    }
}

fn street_game(root: &Path) -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.enable_scripting(root);
    game.set_blocking_level_loads(true);
    game
}

/// A server that plays the street, and where it listens.
fn street_server(root: &Path) -> (TickLoop, String) {
    let mut server = street_game(root);
    server.request_level("street.level");
    server.tick_once();
    server.set_world_roles(fixtures::all_roles());
    let address = server.host(([127, 0, 0, 1], 0).into(), None);
    let address = address.expect("listens").to_string();
    (server, address)
}

/// The next player of the server, which is the first of `games`.
fn join_street(games: &mut Vec<TickLoop>, root: &Path, address: &str, player: PlayerId) {
    let mut client = street_game(root);
    client.connect(address, None).expect("connects");
    games.push(client);
    run_until(games, "a player joins", |g| {
        g.last()
            .is_some_and(|game| game.level_streaming().is_some())
            && role(&g[0], PLAYER_CHARACTER_ROLE, player).is_some()
    });
}

/// Look from `x`: what is around it comes in.
fn view(game: &TickLoop, x: f64) {
    let mut store = game.scene_store.write_traced();
    store.world.set_asset_focus([x, 0.0, 0.0]);
}

/// A server has what is around each of its players, and a player only what is
/// around themselves.
#[test]
fn players_far_apart_each_have_their_part_of_a_streaming_level() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    for player in 1..3 {
        join_street(&mut games, project.path(), &address, player);
    }
    let character = |game: &TickLoop, player| role(game, PLAYER_CHARACTER_ROLE, player);
    stand(&games[0], character(&games[0], 1).expect("there"), 450.0);
    stand(&games[0], character(&games[0], 2).expect("there"), 900.0);
    view(&games[1], 450.0);
    view(&games[2], 900.0);
    run_until(&mut games, "everyone has their part", |g| {
        [0, 45, 90].iter().all(|lamp| has(&g[0], *lamp))
            && [20, 25, 65, 70].iter().all(|lamp| !has(&g[0], *lamp))
            && has(&g[1], 45)
            && [0, 90].iter().all(|lamp| !has(&g[1], *lamp))
            && has(&g[2], 90)
            && [0, 45].iter().all(|lamp| !has(&g[2], *lamp))
    });

    // What the server says of one that waits elsewhere is about the level's
    // own, not a new one. The first player is near enough to be told of it.
    stand(&games[0], character(&games[0], 2).expect("there"), 620.0);
    view(&games[2], 620.0);
    run_until(&mut games, "the second player comes nearer", |g| {
        has(&g[0], 57) && has(&g[2], 57) && !has(&g[1], 57)
    });
    let lamp = |game: &TickLoop, n: usize| {
        let store = game.scene_store.read_traced();
        store.world.entity_for(&format!("lamp{n}"))
    };
    let far = lamp(&games[0], 57).expect("there");
    games[0].replicate(far);
    run_until(&mut games, "the first player hears of it", |g| {
        has(&g[1], 57)
    });
    {
        let entity = lamp(&games[1], 57).expect("there");
        let store = games[1].scene_store.read_traced();
        let instances = pulsar_scene_model::attachments::instances(&store.world, entity);
        assert_eq!(instances.len(), 1, "with its component");
    }
    games[0].scene_store.write_traced().world.despawn_tree(far);
    run_until(&mut games, "it goes for everyone", |g| {
        g.iter().all(|game| !has(game, 57))
    });
    view(&games[1], 570.0);
    run_until(&mut games, "the first player walks there", |g| {
        has(&g[1], 60)
    });
    wait(&mut games);
    assert!(games.iter().all(|game| !has(game, 57)), "it is not back");
}

/// The server turns a layer off, or has it only loaded, for those who are there
/// and who joins later.
#[test]
fn a_layer_is_off_for_everyone() {
    use engine_backend::scene::level_streaming::layers::{self, LayerState};

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    join_street(&mut games, project.path(), &address, 1);
    let turn = |game: &TickLoop, on| {
        assert!(layers::set_on(
            &game.scene_store.read_traced().world,
            "east",
            on
        ));
    };
    view(&games[1], 600.0);
    run_until(&mut games, "the player is there", |g| {
        has(&g[1], 59) && has(&g[1], 61)
    });
    turn(&games[0], false);
    run_until(&mut games, "it goes", |g| has(&g[1], 59) && !has(&g[1], 61));

    join_street(&mut games, project.path(), &address, 2);
    view(&games[2], 600.0);
    run_until(&mut games, "the second player is there", |g| {
        has(&g[2], 59) && !has(&g[2], 61)
    });
    let set = layers::set(
        &games[0].scene_store.read_traced().world,
        "east",
        LayerState::Ready,
    );
    assert!(set);
    let is_loaded = |game: &TickLoop| {
        let world = &game.scene_store.read_traced().world;
        layers::state(world, "east") == Some(LayerState::Ready) && layers::is_ready(world, "east")
    };
    run_until(&mut games, "it is loaded", |g| {
        is_loaded(&g[1]) && is_loaded(&g[2])
    });
    assert!(!has(&games[1], 61) && !has(&games[2], 61));
    turn(&games[0], true);
    run_until(&mut games, "it is back", |g| {
        has(&g[1], 61) && has(&g[2], 61)
    });
}

/// The server unloads a layer and turns it on again: it is as the level has it
/// for those who are there and who joins later, also what had been destroyed.
#[test]
fn an_unloaded_layer_is_as_the_level_has_it_for_everyone() {
    use engine_backend::scene::level_streaming::layers;

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    join_street(&mut games, project.path(), &address, 1);
    let lamp = |game: &TickLoop, n: usize| {
        let store = game.scene_store.read_traced();
        store.world.entity_for(&format!("lamp{n}"))
    };
    let x = |game: &TickLoop, n: usize| {
        let store = game.scene_store.read_traced();
        let lamp = store.world.entity_for(&format!("lamp{n}"))?;
        let transform = store.world.get::<pulsar_scene_model::Transform>(lamp)?;
        Some(transform.load().position[0])
    };
    let character = role(&games[0], PLAYER_CHARACTER_ROLE, 1).expect("there");
    stand(&games[0], character, 620.0);
    view(&games[1], 620.0);
    run_until(&mut games, "the player is there", |g| {
        has(&g[0], 61) && has(&g[1], 61) && has(&g[1], 62)
    });
    let shared = lamp(&games[0], 61).expect("there");
    games[0].replicate(shared);
    wait(&mut games);
    games[0]
        .scene_store
        .write_traced()
        .world
        .despawn_tree(shared);
    run_until(&mut games, "it is destroyed for everyone", |g| {
        !has(&g[0], 61) && !has(&g[1], 61)
    });
    for game in &games {
        stand(game, lamp(game, 62).expect("there"), 625.0);
    }

    {
        let store = games[0].scene_store.read_traced();
        assert!(layers::unload(&store.world, "east"));
        assert!(layers::set_on(&store.world, "east", true));
    }
    run_until(&mut games, "it is as it was", |g| {
        g.iter()
            .all(|game| has(game, 61) && x(game, 62) == Some(620.0))
    });
    wait(&mut games);
    assert!(games.iter().all(|game| has(game, 61)));
    join_street(&mut games, project.path(), &address, 2);
    view(&games[2], 620.0);
    run_until(&mut games, "the second player has all of it", |g| {
        has(&g[2], 61) && has(&g[2], 62)
    });
    wait(&mut games);
    assert!(games.iter().all(|game| has(game, 61)));
}

/// Something of a layer is to be told to the players when the layer was unloaded
/// a moment ago: it is the object the level brings in again.
#[test]
fn what_an_unloaded_layer_brings_back_can_be_replicated_at_once() {
    use engine_backend::scene::level_streaming::layers;

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, _) = street_server(project.path());
    let mut games = vec![server];
    view(&games[0], 620.0);
    run_until(&mut games, "it is there", |g| has(&g[0], 61));
    let lamp = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        store.world.entity_for("lamp61").expect("there")
    };
    let before = lamp(&games[0]);
    {
        let store = games[0].scene_store.read_traced();
        assert!(layers::unload(&store.world, "east"));
        assert!(layers::set_on(&store.world, "east", true));
    }
    games[0].replicate(before);
    let now = lamp(&games[0]);
    assert_ne!(now, before);
    wait(&mut games);
    assert_eq!(lamp(&games[0]), now);
    let store = games[0].scene_store.read_traced();
    assert!(store.world.get::<super::Replicated>(now).is_some());
}

/// Play changed a part of the level and everyone left it: who joins later finds
/// it as play made it.
#[test]
fn who_joins_late_finds_what_play_changed() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    join_street(&mut games, project.path(), &address, 1);
    let character = |games: &[TickLoop], player| {
        role(&games[0], PLAYER_CHARACTER_ROLE, player).expect("spawned")
    };
    let lamp = |game: &TickLoop, n: usize| {
        let store = game.scene_store.read_traced();
        store.world.entity_for(&format!("lamp{n}"))
    };
    let height = |game: &TickLoop, n: usize| {
        let lamp = lamp(game, n)?;
        let store = game.scene_store.read_traced();
        let transform = store.world.get::<pulsar_scene_model::Transform>(lamp)?;
        Some(transform.load().position[1])
    };

    let first = character(&games, 1);
    stand(&games[0], first, 600.0);
    view(&games[1], 600.0);
    run_until(&mut games, "the first player is there", |g| {
        [60, 61].iter().all(|n| has(&g[0], *n) && has(&g[1], *n))
    });
    // One is moved, and one is destroyed.
    let [moved, gone] = [60, 61].map(|n| lamp(&games[0], n).expect("there"));
    games[0].replicate(moved);
    games[0].replicate(gone);
    wait(&mut games);
    {
        let mut store = games[0].scene_store.write_traced();
        let transform = store.world.get_mut::<pulsar_scene_model::Transform>(moved);
        transform.expect("alive").get_mut().position[1] = 7.0;
        store.world.despawn_tree(gone);
    }
    run_until(&mut games, "the first player sees both", |g| {
        height(&g[1], 60) == Some(7.0) && !has(&g[1], 61)
    });
    stand(&games[0], first, 0.0);
    view(&games[1], 0.0);
    run_until(&mut games, "nobody is there any more", |g| {
        !has(&g[0], 63) && !has(&g[1], 63)
    });

    join_street(&mut games, project.path(), &address, 2);
    let second = character(&games, 2);
    stand(&games[0], second, 600.0);
    view(&games[2], 600.0);
    run_until(&mut games, "the second player is there", |g| {
        has(&g[2], 63) && height(&g[2], 60) == Some(7.0)
    });
    wait(&mut games);
    assert_eq!(height(&games[2], 60), Some(7.0));
    assert!(games.iter().all(|game| !has(game, 61)), "it is not back");
}

/// What a server or a player changed without telling anyone leaves with its part
/// of the level, and comes back as it was. The server may still share it then.
#[test]
fn what_play_changed_leaves_a_session_and_comes_back() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    join_street(&mut games, project.path(), &address, 1);
    let character = role(&games[0], PLAYER_CHARACTER_ROLE, 1).expect("spawned");
    let lamp = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        store.world.entity_for("lamp60")
    };
    let height = |game: &TickLoop| {
        let lamp = lamp(game)?;
        let store = game.scene_store.read_traced();
        let transform = store.world.get::<pulsar_scene_model::Transform>(lamp)?;
        Some(transform.load().position[1])
    };
    let go = |games: &[TickLoop], x| {
        stand(&games[0], character, x);
        view(&games[1], x);
    };
    go(&games, 600.0);
    run_until(&mut games, "it is there", |g| {
        g.iter().all(|game| has(game, 60))
    });
    for (game, to) in games.iter().zip([1.0, 2.0]) {
        let lamp = lamp(game).expect("there");
        let mut store = game.scene_store.write_traced();
        let transform = store.world.get_mut::<pulsar_scene_model::Transform>(lamp);
        transform.expect("alive").get_mut().position[1] = to;
    }
    wait(&mut games);
    go(&games, 0.0);
    run_until(&mut games, "it leaves for both", |g| {
        g.iter().all(|game| !has(game, 60))
    });
    go(&games, 600.0);
    run_until(&mut games, "it is back for both", |g| {
        height(&g[0]) == Some(1.0) && height(&g[1]) == Some(2.0)
    });

    let shared = lamp(&games[0]).expect("there");
    games[0].replicate(shared);
    run_until(&mut games, "the player has the server's", |g| {
        height(&g[1]) == Some(1.0)
    });
}

/// A player's connection drops without a word, as when their network or their
/// machine does, while the level streams in around them. The server notices by
/// the silence, and takes their character, their controller and what only they
/// needed of the level.
#[test]
fn a_dropped_connection_while_the_level_streams_leaves_nothing_behind() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    for player in 1..3 {
        join_street(&mut games, project.path(), &address, player);
    }
    let character = role(&games[0], PLAYER_CHARACTER_ROLE, 2).expect("there");
    stand(&games[0], character, 900.0);
    view(&games[2], 900.0);
    run_until(&mut games, "the far end comes in for them", |g| {
        has(&g[0], 90)
    });
    // Gone, with the level on its way to them: no goodbye.
    drop(games.pop());
    run_until(&mut games, "the server gives them up", |g| {
        role(&g[0], PLAYER_CHARACTER_ROLE, 2).is_none()
            && role(&g[0], PLAYER_CONTROLLER_ROLE, 2).is_none()
            && g.iter().all(|game| count(game, "Hero") == 1)
    });
    assert_eq!(count(&games[0], "Pad"), 1);
    run_until(&mut games, "what only they needed goes", |g| {
        !has(&g[0], 90)
    });
    assert_eq!(games[0].net_status().peers, 1);

    // And one who drops before their level is there leaves nothing either.
    let mut client = street_game(project.path());
    client.set_blocking_level_loads(false);
    client.connect(&address, None).expect("connects");
    games.push(client);
    run_until(&mut games, "they connect", |g| g[0].net_status().peers == 2);
    drop(games.pop());
    run_until(&mut games, "they are gone", |g| {
        g[0].net_status().peers == 1 && count(&g[0], "Hero") == 1 && count(&g[0], "Pad") == 1
    });
}

/// A character that is elsewhere at once, as after a portal, takes what its
/// player is told of with it: the far end comes, what was around them goes,
/// and those they left no longer see them. Coming back undoes all of it.
#[test]
fn who_is_elsewhere_at_once_is_told_of_there_and_not_of_here() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = project();
    street(project.path());
    let content = pulsar_content::ContentRoot::project(project.path());
    let _installed = Installed::new(content);
    let (server, address) = street_server(project.path());
    let mut games = vec![server];
    for player in 1..3 {
        join_street(&mut games, project.path(), &address, player);
    }
    run_until(&mut games, "they see each other", |g| {
        g[1..].iter().all(|game| count(game, "Hero") == 2)
    });
    let character = role(&games[0], PLAYER_CHARACTER_ROLE, 2).expect("there");
    for (x, seen, near, far) in [(900.0, 1, 0, 90), (0.0, 2, 90, 0)] {
        stand(&games[0], character, x);
        view(&games[2], x);
        run_until(&mut games, "the second player is there", |g| {
            count(&g[1], "Hero") == seen && has(&g[2], far) && !has(&g[2], near)
        });
    }
}
