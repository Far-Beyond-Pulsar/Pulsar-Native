//! A Blueprint game that four players join over a bad network: 100 ms each
//! way, one datagram in twenty lost. Their characters answer at once, end up
//! where the server has them, and everyone sees everyone there. They talk to
//! those near them and those on their channel. And who shoots at a runner hits
//! what they aim at.

use std::time::{Duration, Instant};

use audio_plugin::audio_component::component as audio;
use installed_plugins as _;
use npcs_plugin::npcs_component::budget;
use npcs_plugin::npcs_component::controller::Brain;
use npcs_plugin::npcs_component::npcs_behavior::tree::Value as Tree;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use pulsar_class::replication::local_player;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_net::clock::ByHand;
use pulsar_net::link_sim::LinkQuality;
use pulsar_scenedb::{Entity, SharedCell};
use pulsar_script_vm::Value as Script;
use pulsar_settings::project::multiplayer;
use pulsar_world_registry::pulsar_scene_model::motion::Mirrored;
use pulsar_world_registry::pulsar_scene_model::{attachments, talk, Transform};
use pulsar_world_registry::{component_id_for_class, SessionKind};
use quasar_voice::{Opens, Talker};
use serde_json::{json, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::session::session;

const PLAYERS: usize = 4;
const LINK: LinkQuality = LinkQuality {
    loss: 0.05,
    latency: Duration::from_millis(100),
    jitter: Duration::from_millis(10),
    bytes_per_s: 0,
    queue: Duration::ZERO,
};
pub(super) const CHARACTER: &str = "CharacterComponent";
pub(super) const CONTROLLER: &str = "CharacterControllerComponent";
const VOICE: &str = "VoiceChatComponent";
/// The events that run on the server.
const SCORE: &str = "evt_score";
const SHOOT: &str = "evt_shoot";
/// Where it is told to.
const AT: [&str; 3] = ["at_x", "at_y", "at_z"];

/// On the machine of its player, the character walks as far forward as its
/// variable `forward` says, and once, at tick 120, asks the server for a
/// point. Everyone is told the points. When its variable `fire` is 1, it
/// asks the server to shoot at a place, which counts `hits`.
pub(super) fn runner() -> Value {
    let mut g = Graph::default();
    g.event("spawned", "event::on::Runner.on_spawned", &[]);
    g.event(
        "possessed",
        "event::on::Runner.on_possessed",
        &[("controller_id", "u64")],
    );
    g.event("unpossessed", "event::on::Runner.on_unpossessed", &[]);

    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.node(
        "is_mine",
        "native::game::is_mine",
        json!({}),
        &[("entity", "entity")],
        &[("result", "bool")],
    );
    g.node(
        "mine",
        "branch",
        json!({}),
        &[("exec", "exec"), ("condition", "bool")],
        &[("True", "exec"), ("False", "exec")],
    );
    g.wire("is_mine", "result", "mine", "condition");
    g.then("tick", "Body", "mine");
    g.get("forward", "forward", "f64");
    g.node(
        "walk",
        "comp_call::CharacterComponent::set_move",
        json!({ "x": 0.0 }),
        &[
            ("exec", "exec"),
            ("component_ref", CHARACTER),
            ("x", "f32"),
            ("y", "f32"),
        ],
        &[("exec_out", "exec")],
    );
    g.wire("forward", "value", "walk", "y");
    g.then("mine", "True", "walk");
    g.increment("counted", "ticks");
    g.then("walk", "exec_out", "counted");
    g.when_equals("time", "ticks", 120);
    g.then("counted", "exec_out", "time");
    let event = json!({ "event_uid": SCORE });
    g.node(
        "ask",
        &format!("custom_event_dispatch:{SCORE}"),
        event.clone(),
        &[("exec", "exec")],
        &[("exec_out", "exec")],
    );
    g.then("time", "True", "ask");

    g.when_equals("trigger", "fire", 1);
    g.then("time", "False", "trigger");
    g.set("fired", "fire", "i64", json!({ "value": 0 }));
    g.then("trigger", "True", "fired");
    let shoot = json!({ "event_uid": SHOOT });
    let at = AT.map(|at| (at, "f64"));
    g.node(
        "pull",
        &format!("custom_event_dispatch:{SHOOT}"),
        shoot.clone(),
        &[&[("exec", "exec")], &at[..]].concat(),
        &[("exec_out", "exec")],
    );
    for at in AT {
        g.get(at, at, "f64");
        g.wire(at, "value", "pull", at);
    }
    g.then("fired", "exec_out", "pull");
    g.node(
        "shoot",
        &format!("custom_event:{SHOOT}"),
        shoot,
        &[],
        &[&[("Body", "exec")], &at[..]].concat(),
    );
    g.node(
        "place",
        "native::Vec3::new",
        json!({}),
        &[("x", "f64"), ("y", "f64"), ("z", "f64")],
        &[("result", "Vec3")],
    );
    for (axis, at) in ["x", "y", "z"].into_iter().zip(AT) {
        g.wire("shoot", at, "place", axis);
    }
    g.node(
        "struck",
        "native::physics::overlap_sphere",
        json!({ "radius": 0.1, "layers": "" }),
        &[("center", "Vec3"), ("radius", "f64"), ("layers", "String")],
        &[("result", "Vec<Entity>")],
    );
    g.wire("place", "result", "struck", "center");
    g.node(
        "nobody",
        "array_is_empty",
        json!({}),
        &[("array", "Vec<Entity>")],
        &[("result", "bool")],
    );
    g.wire("struck", "result", "nobody", "array");
    g.node(
        "met",
        "branch",
        json!({}),
        &[("exec", "exec"), ("condition", "bool")],
        &[("True", "exec"), ("False", "exec")],
    );
    g.wire("nobody", "result", "met", "condition");
    g.then("shoot", "Body", "met");
    g.increment("scored_hit", "hits");
    g.then("met", "False", "scored_hit");

    g.node(
        "score",
        &format!("custom_event:{SCORE}"),
        event,
        &[],
        &[("Body", "exec")],
    );
    g.increment("scored", "points");
    g.then("score", "Body", "scored");

    let mut variables = vec![
        ("ticks", "i64", "0"),
        ("points", "i64", "0"),
        ("forward", "f64", "0.0"),
        ("fire", "i64", "0"),
        ("hits", "i64", "0"),
    ];
    variables.extend(AT.map(|at| (at, "f64", "0.0")));
    let mut class = g.blueprint(&variables, &["pulsar.PlayerCharacter"]);
    let at = AT.map(|at| json!({ "name": at, "type_name": "f64" }));
    class["local_events"] = json!([
        { "uid": SCORE, "name": "Score", "fields": [], "return_type": "()", "runs_on": "server" },
        { "uid": SHOOT, "name": "Shoot", "fields": at, "return_type": "()", "runs_on": "server" },
    ]);
    class["variables"][1]["replicated"] = json!("everyone");
    class
}

/// The game, packaged and installed as this process's content.
fn content(out: &std::path::Path) -> ContentRoot {
    content_with(out, &[], Vec::new(), json!({}))
}

/// [`content`] with `objects` in its level beside the ground, their
/// `components`, and the project's `files`.
fn content_with(
    out: &std::path::Path,
    files: &[(&str, Value)],
    objects: Vec<Value>,
    mut components: Value,
) -> ContentRoot {
    let source = tempfile::tempdir().expect("a folder");
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Runners\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    let slot = |n: u32, class: &str| {
        json!({
            "slot_id": format!("9e000000-0000-4000-8000-0000000000{n:02x}"),
            "class_name": class, "enabled": true, "data": {}
        })
    };
    write_class(
        root,
        "Runner",
        "9e000000-0000-4000-8000-000000000001",
        &runner(),
        json!([slot(1, CHARACTER), slot(2, CONTROLLER), slot(3, VOICE)]),
    );
    let ground = json!([component(
        "ColliderComponent",
        json!({ "half_extents": [100.0, 0.5, 100.0] })
    )]);
    for (name, file) in files {
        write(&root.join(name), &file.to_string());
    }
    components["ground"] = ground;
    let mut all = vec![object("ground", -0.5)];
    all.extend(objects);
    write(
        &root.join("scene/a.level"),
        &level(
            all,
            components,
            json!({
                "player_character_blueprint": "classes/Runner.class/graph_save.json",
                "player_start": [0.0, 1.5, 0.0]
            }),
        ),
    );
    package_loose(root, out);
    ContentRoot::open(out.join("Content")).expect("it was packaged")
}

fn new_game(kind: SessionKind) -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(kind);
    game.set_blocking_level_loads(true);
    game.collect_script_problems(true);
    game
}

/// The server, then the players' machines.
pub(super) struct Session {
    pub(super) games: Vec<TickLoop>,
    due: Instant,
    network: ByHand,
}

impl Session {
    pub(super) fn open(content: &ContentRoot, players: usize) -> Self {
        let network = ByHand::stop();
        let mut server = new_game(SessionKind::Headless);
        let address = server
            .serve(([127, 0, 0, 1], 0).into(), None, Some(players))
            .expect("listens")
            .to_string();
        let mut games = vec![server];
        for player in 0..players {
            let mut game = new_game(SessionKind::Standalone);
            // The microphone of this machine is not theirs.
            let mut store = game.scene_store.write_traced();
            audio::want(&mut store.world, |wanted| wanted.is_mute = true);
            drop(store);
            game.set_save_dir(content.root().join(format!("../player {player}")));
            game.connect_over(&address, None, LINK).expect("connects");
            games.push(game);
        }
        for game in &mut games {
            standalone::start_game(game, content);
            game.process_level_requests().expect("the level loads");
        }
        Self {
            games,
            due: Instant::now(),
            network,
        }
    }

    /// Of `games` that were started otherwise: a server, the players' machines,
    /// and what else goes on.
    pub(super) fn of(games: Vec<TickLoop>) -> Self {
        Self {
            games,
            due: Instant::now(),
            network: ByHand::stop(),
        }
    }

    /// One tick of every machine and of the network's clock, no faster than
    /// real time. A machine that has too much to do makes all of it slower.
    pub(super) fn tick(&mut self) {
        for game in &mut self.games {
            game.tick_once();
            // Else a step may show a tick late, and two of them in the next.
            installed_plugins::physics_plugin::wait_idle(game.session());
        }
        self.network.pass(HEADLESS_STEP);
        self.due += HEADLESS_STEP;
        // The server's network thread needs a moment too.
        let least = Instant::now() + Duration::from_millis(5);
        self.due = self.due.max(least);
        std::thread::sleep(self.due - Instant::now());
    }

    pub(super) fn tick_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.tick();
        }
    }

    /// The character of player 1 and on.
    fn pawn(&self, player: usize) -> Option<Entity> {
        let driver = self.games[player].scripts.as_ref()?.lock().ok()?;
        driver.possessed_pawn()
    }

    /// What `game` calls `player`'s character.
    pub(super) fn seen_by(&self, game: usize, player: usize) -> Option<Entity> {
        let pawn = self.pawn(player)?;
        let store = self.games[player].scene_store.read_traced();
        let id = store.world.stable_id_of(pawn)?.to_owned();
        drop(store);
        let store = self.games[game].scene_store.read_traced();
        store.world.entity_for(&id)
    }

    /// Where `player`'s character is on machine `game`.
    fn place(&self, game: usize, player: usize) -> [f64; 3] {
        let entity = self.seen_by(game, player).expect("everyone sees everyone");
        let store = self.games[game].scene_store.read_traced();
        let transform = store.world.get::<Transform>(entity);
        SharedCell::load(transform.expect("it is somewhere")).position
    }

    /// How far machine `game` is wrong about `player`'s character.
    fn error(&self, game: usize, player: usize) -> f64 {
        away(self.place(game, player), self.place(0, player))
    }

    pub(super) fn set_variable(&mut self, player: usize, name: &str, value: Script) {
        let pawn = self.pawn(player).expect("possessed");
        let scripts = self.games[player].scripts.as_ref().expect("scripts");
        let mut driver = scripts.lock().expect("no panic");
        let instance = driver.instance_of(pawn).expect("it runs").to_owned();
        let set = driver.runtime_mut().set_variable(&instance, name, value);
        set.expect("it has the variable");
    }

    fn variable(&self, game: usize, player: usize, name: &str) -> Option<Script> {
        let entity = self.seen_by(game, player)?;
        let driver = self.games[game].scripts.as_ref()?.lock().ok()?;
        let instance = driver.instance_of(entity)?;
        driver.runtime().variable(instance, name).cloned()
    }

    fn set_character(&mut self, player: usize, property: &str, value: Value) {
        let pawn = self.pawn(player).expect("possessed");
        let mut store = self.games[player].scene_store.write_traced();
        pulsar_world_registry::set_component_property(
            &mut store.world,
            pawn,
            CHARACTER,
            0,
            property,
            value,
        )
        .expect("it has the property");
    }

    /// A property of `player`'s character on machine `game`.
    fn read(&self, game: usize, player: usize, class: &str, property: &str) -> Value {
        let entity = self.seen_by(game, player).expect("everyone sees everyone");
        let store = self.games[game].scene_store.read_traced();
        pulsar_world_registry::get_component_property(&store.world, entity, class, 0, property)
            .expect("it has the property")
    }

    /// How fast machine `game` shows `player`'s character to go.
    fn speed(&self, game: usize, player: usize) -> f32 {
        let entity = self.seen_by(game, player).expect("everyone sees everyone");
        let store = self.games[game].scene_store.read_traced();
        let mirrored = store.world.get::<Mirrored>(entity).expect("not theirs");
        let [x, _, z] = mirrored.velocity;
        x.hypot(z)
    }

    fn move_on_server(&mut self, player: usize, by: [f64; 3]) {
        let entity = self.seen_by(0, player).expect("the server has everyone");
        let mut store = self.games[0].scene_store.write_traced();
        let mut transform = store.world.get_mut::<Transform>(entity).expect("it is");
        let position = &mut transform.get_mut().position;
        for (axis, by) in position.iter_mut().zip(by) {
            *axis += by;
        }
    }

    pub(super) fn corrections(&self) -> Vec<usize> {
        let clients = self.games[1..].iter();
        clients.map(|game| game.net_status().corrections).collect()
    }

    fn run(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.tick();
        }
    }

    /// Everyone walks for `ticks`; the farthest any player's own character
    /// went in one tick.
    fn walk(&mut self, ticks: usize) -> f64 {
        let mut farthest = 0.0_f64;
        let mut last: Vec<_> = (1..=PLAYERS).map(|p| self.place(p, p)).collect();
        for _ in 0..ticks {
            self.tick();
            for (player, last) in (1..).zip(&mut last) {
                let now = self.place(player, player);
                farthest = farthest.max(away(now, *last));
                *last = now;
            }
        }
        farthest
    }
}

fn away(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|axis| (a[axis] - b[axis]).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// Player 1 jumps, then crouches: the others see it.
fn jump_and_crouch(session: &mut Session) {
    let ground = session.place(0, 1)[1];
    session.set_character(1, "jump", json!(true));
    let mut highest = [0.0_f64; PLAYERS + 1];
    for _ in 0..90 {
        session.tick();
        for (game, highest) in highest.iter_mut().enumerate() {
            *highest = highest.max(session.place(game, 1)[1] - ground);
        }
    }
    assert!(highest[0] > 1.0, "it jumped: {highest:?}");
    let same = |height: &f64| (height - highest[0]).abs() < 0.05;
    assert!(highest.iter().all(same), "{highest:?}");

    session.set_character(1, "crouch", json!(true));
    session.walk(60);
    for game in 0..=PLAYERS {
        assert_eq!(
            session.read(game, 1, CHARACTER, "crouching"),
            true,
            "{game}"
        );
        let height = session.read(game, 1, CONTROLLER, "capsule_height");
        let height = height.as_f64().expect("a number");
        assert!((height - 1.2).abs() < 0.001, "{height} m high on {game}");
    }
    session.set_character(1, "crouch", json!(false));
    session.walk(60);
    for game in 0..=PLAYERS {
        assert_eq!(
            session.read(game, 1, CHARACTER, "crouching"),
            false,
            "{game}"
        );
    }
}

/// Player 1 speaks for a second and a half; who of the others hears them, by
/// their machine.
fn who_hears_player_1(session: &mut Session) -> Vec<usize> {
    let world = |game: &TickLoop| local_player(&game.scene_store.read_traced().world);
    let speaker = world(&session.games[1]);
    let mut talker = Talker::new(48_000);
    talker.set_opens(Opens::Always);
    let mut heard = [0; PLAYERS + 1];
    let began = Instant::now();
    for tick in 0..90 {
        let tone = (0..800).map(|n| 0.3 * ((tick * 800 + n) as f32 * 0.04).sin());
        let tone: Vec<f32> = tone.collect();
        let mut store = session.games[1].scene_store.write_traced();
        talker.say(&tone, |packet| {
            assert!(talk::say(&mut store.world, packet.to_vec()));
        });
        drop(store);
        session.tick();
        for (game, heard) in session.games.iter().zip(&mut heard) {
            let store = game.scene_store.read_traced();
            let talks = |(player, _): (i64, f32)| player == speaker;
            *heard += usize::from(audio::talking(&store.world).any(talks));
        }
    }
    // The loudspeakers keep real time: in a slower game there are pauses
    // between the words.
    let is_slow = began.elapsed() > 100 * HEADLESS_STEP;
    let least = if is_slow { 10 } else { 60 };
    // For the next one, who has walked away.
    session.walk(30);
    let hears = |game: &usize| {
        // With 100 ms on the way there and back, and the lost packets made up.
        assert!(heard[*game] == 0 || heard[*game] > least, "{heard:?}");
        heard[*game] > 0
    };
    (0..=PLAYERS).filter(hears).collect()
}

/// Player 2 stands 3 m from player 1, the others 45 m.
fn talk_to_each_other(session: &mut Session) {
    let [x, _, z] = session.place(0, 1);
    let inward = |at: f64| -at.signum();
    for (player, dx, dz) in [(2, 3.0, 0.0), (3, 45.0, 0.0), (4, 0.0, 45.0)] {
        let [x2, _, z2] = session.place(0, player);
        let to = [x + inward(x) * dx - x2, 0.0, z + inward(z) * dz - z2];
        session.move_on_server(player, to);
    }
    session.walk(30);
    assert_eq!(who_hears_player_1(session), [2]);

    // The server puts players 1 and 3 on a channel.
    for player in [1, 3] {
        let entity = session.seen_by(0, player).expect("the server has everyone");
        let mut store = session.games[0].scene_store.write_traced();
        let (world, team) = (&mut store.world, json!("red"));
        pulsar_world_registry::set_component_property(world, entity, VOICE, 0, "channel", team)
            .expect("it has the property");
    }
    session.walk(10);
    assert_eq!(who_hears_player_1(session), [2, 3]);

    let speaker = local_player(&session.games[1].scene_store.read_traced().world);
    let mut store = session.games[2].scene_store.write_traced();
    audio::want(&mut store.world, |wanted| {
        wanted.silenced.insert(speaker);
    });
    drop(store);
    assert_eq!(who_hears_player_1(session), [3]);
}

#[test]
fn four_players_run_over_a_bad_network() {
    let _session = session();
    let out = tempfile::tempdir().expect("a folder");
    let content = content(out.path());
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");
    let mut session = Session::open(&content, PLAYERS);
    session.tick_until("everyone sees everyone", |s| {
        (1..=PLAYERS).all(|p| (0..=PLAYERS).all(|g| s.seen_by(g, p).is_some()))
    });
    // They land and stand.
    session.walk(120);
    for player in 1..=PLAYERS {
        let error = session.error(player, player);
        assert!(error < 0.01, "player {player} stands {error} m away");
        assert!(session.place(0, player)[1] > 0.5, "on the ground");
    }

    // Each walks away from the start, at once: the server hears of it 6 ticks
    // later.
    let from: Vec<_> = (1..=PLAYERS).map(|p| session.place(0, p)).collect();
    for player in 1..=PLAYERS {
        let [x, _, z] = from[player - 1];
        let outward = (-x).atan2(-z).to_degrees();
        session.set_character(player, "control_yaw", json!(outward));
        session.set_variable(player, "forward", Script::Float(1.0));
    }
    session.walk(4);
    for player in 1..=PLAYERS {
        let here = away(session.place(player, player), from[player - 1]);
        let there = away(session.place(0, player), from[player - 1]);
        assert!(
            here > 0.01 && there < here,
            "{player}: {here}, server {there}"
        );
    }
    let mut farthest = session.walk(120);
    for player in 1..=PLAYERS {
        session.set_character(player, "sprint", json!(true));
    }
    farthest = farthest.max(session.walk(120));
    let walking = session.corrections();
    // The others see them run on the ground, 3.5 m in half a second.
    let pairs = [(1, 2), (2, 3), (3, 4), (4, 1)];
    let before = pairs.map(|(game, player)| session.place(game, player));
    farthest = farthest.max(session.walk(30));
    for ((game, player), before) in pairs.into_iter().zip(before) {
        let went = away(session.place(game, player), before);
        assert!(
            (2.8..4.2).contains(&went),
            "{game} sees {player} go {went} m"
        );
        assert!(session.speed(game, player) > 2.0);
        assert_eq!(session.read(game, player, CONTROLLER, "grounded"), true);
    }

    // They stop: everyone is where the server has them, on every machine.
    for player in 1..=PLAYERS {
        session.set_variable(player, "forward", Script::Float(0.0));
    }
    session.walk(120);
    eprintln!(
        "corrections while walking {walking:?}, in all {:?}",
        session.corrections()
    );
    eprintln!("farthest in one tick: {farthest:.3} m");
    for player in 1..=PLAYERS {
        let distance = away(session.place(0, player), from[player - 1]);
        eprintln!("player {player} went {distance:.2} m");
        // 2 s at 4 m/s and 2.5 s at 7 m/s.
        assert!((23.0..28.0).contains(&distance), "{player}: {distance} m");
        for game in 1..=PLAYERS {
            let error = session.error(game, player);
            assert!(error < 0.01, "{game} has {player} {error} m away");
        }
    }
    let ended = session.place(0, 1);
    // 7 m/s is 0.12 m a tick.
    assert!(farthest < 0.2, "nobody's own character jumps: {farthest} m");
    jump_and_crouch(&mut session);
    // The server moves a character: its player's machine follows.
    session.move_on_server(1, [3.0, 0.0, -2.0]);
    session.walk(120);
    for game in 1..=PLAYERS {
        let error = session.error(game, 1);
        assert!(error < 0.01, "{game} has the moved one {error} m away");
    }
    let moved = away(session.place(0, 1), ended);
    assert!((moved - 13.0_f64.sqrt()).abs() < 0.05, "it moved {moved} m");
    // Each asked for a point, once.
    for player in 1..=PLAYERS {
        for game in 0..=PLAYERS {
            let points = session.variable(game, player, "points");
            assert_eq!(points, Some(Script::Int(1)), "{player} on {game}");
        }
    }
    talk_to_each_other(&mut session);
    for game in &mut session.games {
        let problems = game.take_script_problems();
        assert!(problems.is_empty(), "{problems:?}");
    }
}

/// Player 2 sprints up and down 8 m in front of player 1, who shoots at the
/// middle of what their machine shows. How many of the `shots` hit.
fn shoot_at_a_runner(session: &mut Session, shots: usize) -> i64 {
    session.tick_until("they see each other", |s| {
        (1..=2).all(|p| (0..=2).all(|g| s.seen_by(g, p).is_some()))
    });
    session.run(120);
    let ([x, _, z], [x2, _, z2]) = (session.place(0, 1), session.place(0, 2));
    session.move_on_server(2, [x - x2 - 4.0, 0.0, z - z2 - 8.0]);
    session.run(60);
    session.set_character(2, "sprint", json!(true));
    session.set_variable(2, "forward", Script::Float(1.0));
    let mut behind = f64::MAX;
    for shot in 0..shots {
        // Along x, and back.
        let yaw = if shot % 2 == 0 { -90.0 } else { 90.0 };
        session.set_character(2, "control_yaw", json!(yaw));
        session.run(50);
        for (at, place) in AT.into_iter().zip(session.place(1, 2)) {
            session.set_variable(1, at, Script::Float(place));
        }
        session.set_variable(1, "fire", Script::Int(1));
        behind = behind.min(session.error(1, 2));
    }
    session.run(60);
    let hits = session.variable(0, 1, "hits");
    let hits = hits.and_then(|hits| hits.as_int()).expect("a number");
    eprintln!("{hits} of {shots} hit; the target was {behind:.2} m further, at least");
    // Farther than a character is wide, and it runs on while the shot travels.
    assert!(behind > 0.7, "it ran: {behind} m");
    hits
}

#[test]
fn a_shot_hits_what_its_player_aimed_at() {
    let _session = session();
    let out = tempfile::tempdir().expect("a folder");
    let content = content(out.path());
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");
    let open = |ms: i64| {
        let set = |ms: i64| {
            let settings = engine_state::settings::global_config();
            let settings = settings.owner_handle(multiplayer::NS, multiplayer::OWNER);
            let set = settings.map(|s| s.set(multiplayer::LAG_COMPENSATION_MS.0, ms));
            assert!(matches!(set, Some(Ok(()))), "there is such a setting");
        };
        set(ms);
        let session = Session::open(&content, 2);
        set(multiplayer::LAG_COMPENSATION_MS.4);
        session
    };
    // A shot is 350 ms old when it arrives, and twice that if it was lost once.
    assert_eq!(shoot_at_a_runner(&mut open(1000), 10), 10);
    // Without it, the shots go where the runner was.
    assert_eq!(shoot_at_a_runner(&mut open(0), 4), 0);
}

// ── NPCs and the players of a server ────────────────────────────────────────

/// Goes to whom the sense `sense` names.
fn goes_to(sense: &str) -> Value {
    json!({
        "version": 1, "root": "top",
        "memory": [{ "id": "w", "name": "Whom", "type": "object",
            "filled_by": { "sense": sense } }],
        "nodes": {
            "top": { "kind": "selector", "children": ["chase", "rest"] },
            "chase": { "kind": "sequence", "children": ["go", "rest"],
                "conditions": [{ "value": "w", "is": "set", "on_change": "both" }] },
            "go": { "kind": "move_to",
                "settings": { "to": { "memory": "w" }, "within": 2.5, "speed": "run" } },
            "rest": { "kind": "wait", "settings": { "seconds": 10000.0 } }
        }
    })
}

/// An NPC with a body at `at`, turned `yaw` degrees, that runs `behavior`.
fn npc(id: &str, at: [f64; 3], yaw: f64, behavior: &str) -> (Value, Value) {
    let mut npc = object(id, 0.0);
    npc["transform"]["position"] = json!(at);
    npc["transform"]["rotation"] = json!([0.0, yaw, 0.0]);
    let components = json!([
        component(CHARACTER, json!({})),
        component(CONTROLLER, json!({})),
        component("NavAgentComponent", json!({})),
        component("NoticeableComponent", json!({ "team": "guards" })),
        component(
            "SensesComponent",
            json!({ "hearing": 0.0, "forgets_after": 60.0 })
        ),
        component(
            "AiControllerComponent",
            json!({ "behavior_asset": format!("{behavior}.behavior") })
        ),
    ]);
    (npc, components)
}

fn stands(game: &TickLoop, id: &str) -> [f64; 3] {
    let store = game.scene_store.read_traced();
    let entity = store.world.entity_for(id).expect("it is there");
    let transform = store.world.get::<Transform>(entity);
    SharedCell::load(transform.expect("it is somewhere")).position
}

/// Whom the NPC `id` of the server is after.
fn after(game: &TickLoop, id: &str) -> Option<Tree> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let npc = world.entity_for(id)?;
    let found = attachments::instances(world, npc)
        .into_iter()
        .find_map(|i| {
            let brain = world.get::<Brain>(i)?;
            let runner = brain.runner.as_ref()?;
            Some(runner.memory()[runner.slot("Whom")?].clone())
        });
    found
}

/// An NPC sees a client's player and chases it. Another, that looks away, is
/// shot at by the client, is told on the server who hurt it, as a game's damage
/// would, and comes too. The client sees both come.
#[test]
fn npcs_of_a_server_chase_a_client_and_go_after_who_shot_them() {
    let _session = session();
    budget::take_the_time_it_needs();
    let out = tempfile::tempdir().expect("a folder");
    let (watcher, watching) = npc("watcher", [0.0, 0.95, -12.0], 180.0, "watches");
    let (guard, guarding) = npc("guard", [14.0, 0.95, 0.0], 0.0, "avenges");
    let navmesh = json!([component(
        "NavmeshComponent",
        json!({ "fits_level": false, "size": [80.0, 10.0, 80.0] })
    )]);
    let content = content_with(
        out.path(),
        &[
            ("watches.behavior", goes_to("seen")),
            ("avenges.behavior", goes_to("attacker")),
        ],
        vec![object("navmesh", 0.0), watcher, guard],
        json!({ "navmesh": navmesh, "watcher": watching, "guard": guarding }),
    );
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");
    let mut session = Session::open(&content, 1);
    session.tick_until("the player is there", |s| {
        s.seen_by(0, 1).is_some() && s.seen_by(1, 1).is_some()
    });
    let near = |s: &Session, id: &str| away(stands(&s.games[1], id), s.place(1, 1)) < 4.5;
    session.tick_until("the watcher comes, on the client's machine", |s| {
        near(s, "watcher")
    });
    let pawn = session.seen_by(0, 1).expect("the server has the player");
    let player = Tree::Object(pawn.bits());
    assert_eq!(after(&session.games[0], "watcher"), Some(player.clone()));

    // The other has not noticed anyone.
    assert_eq!(after(&session.games[0], "guard"), Some(Tree::None));
    assert!(away(stands(&session.games[0], "guard"), [14.0, 0.95, 0.0]) < 0.5);

    for (at, place) in AT.into_iter().zip(stands(&session.games[1], "guard")) {
        session.set_variable(1, at, Script::Float(place));
    }
    session.set_variable(1, "fire", Script::Int(1));
    session.tick_until("the server has the hit", |s| {
        s.variable(0, 1, "hits") == Some(Script::Int(1))
    });
    {
        let mut store = session.games[0].scene_store.write_traced();
        let world = &mut store.world;
        let guard = world.entity_for("guard").expect("it is there");
        let noticeable = attachments::instances(world, guard)
            .into_iter()
            .find(|&i| {
                attachments::meta(world, i).is_some_and(|m| m.class_name == "NoticeableComponent")
            })
            .expect("it is noticed");
        let class = component_id_for_class("NoticeableComponent").expect("a class");
        let mut by: Vec<Box<dyn std::any::Any>> = vec![Box::new(pawn)];
        world
            .call_component_method(noticeable, class, "report_damage", &mut by)
            .expect("it can be hurt");
    }
    session.tick_until("it comes too", |s| near(s, "guard"));
    assert_eq!(after(&session.games[0], "guard"), Some(player));

    let client = session.games[1].scene_store.read_traced();
    assert_eq!(
        client.world.query::<&Brain>().count(),
        0,
        "only the server thinks"
    );
    drop(client);
    for game in &mut session.games {
        let problems = game.take_script_problems();
        assert!(problems.is_empty(), "{problems:?}");
    }
}
