//! Four players run apart through a town that is split into regions, in a packaged
//! game and over a bad network, and meet again. Everyone has ground under them all
//! the way, and everything around each of them is where the level has it, on the
//! server and on their own machine.

use std::time::{Duration, Instant};

use installed_plugins as _;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use pulsar_content::ContentRoot;
use pulsar_game::standalone::{self, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_net::link_sim::LinkQuality;
use pulsar_scenedb::{Entity, SharedCell};
use pulsar_script_vm::Value as Script;
use pulsar_world_registry::pulsar_scene_model::Transform;
use pulsar_world_registry::SessionKind;
use serde_json::json;

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
#[path = "common/stress_town.rs"]
mod stress_town;
use stress_town::{away, content, flat, new_game, wrong_around, Town, CHARACTER, NEAR, SPEED};

const PLAYERS: usize = 4;
/// How long they run each way, seconds.
const RUN: f64 = 12.0;
const LINK: LinkQuality = LinkQuality {
    loss: 0.05,
    latency: Duration::from_millis(100),
    jitter: Duration::from_millis(10),
    bytes_per_s: 0,
    queue: Duration::ZERO,
};

fn in_world(game: &TickLoop, town: &Town) -> usize {
    let store = game.scene_store.read_traced();
    let ids = town.keys();
    ids.filter(|id| store.world.entity_for(id).is_some())
        .count()
}

/// The server, then the players' machines.
struct Session {
    games: Vec<TickLoop>,
    due: Instant,
    slowest: Duration,
    /// The lowest that any machine showed any player.
    lowest: f64,
}

impl Session {
    fn open(content: &ContentRoot) -> Self {
        let mut server = new_game(SessionKind::Headless);
        let address = server.serve(([127, 0, 0, 1], 0).into(), None, Some(PLAYERS));
        let address = address.expect("listens").to_string();
        let mut games = vec![server];
        for player in 0..PLAYERS {
            let mut game = new_game(SessionKind::Standalone);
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
            slowest: Duration::ZERO,
            lowest: f64::MAX,
        }
    }

    fn tick(&mut self) {
        for game in &mut self.games {
            let began = Instant::now();
            game.tick_once();
            self.slowest = self.slowest.max(began.elapsed());
        }
        self.due += HEADLESS_STEP;
        match self.due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => self.due = Instant::now(),
        }
    }

    fn pawn(&self, player: usize) -> Option<Entity> {
        let driver = self.games[player].scripts.as_ref()?.lock().ok()?;
        driver.possessed_pawn()
    }

    /// Where `player`'s character is on machine `game`.
    fn place(&self, game: usize, player: usize) -> Option<[f64; 3]> {
        let pawn = self.pawn(player)?;
        let store = self.games[player].scene_store.read_traced();
        let id = store.world.stable_id_of(pawn)?.to_owned();
        drop(store);
        let store = self.games[game].scene_store.read_traced();
        let entity = store.world.entity_for(&id)?;
        let transform = store.world.get::<Transform>(entity)?;
        Some(SharedCell::load(transform).position)
    }

    fn head(&mut self, player: usize, yaw: f64, forward: f64) {
        let pawn = self.pawn(player).expect("possessed");
        let mut store = self.games[player].scene_store.write_traced();
        pulsar_world_registry::set_component_property(
            &mut store.world,
            pawn,
            CHARACTER,
            0,
            "control_yaw",
            json!(yaw),
        )
        .expect("it has the property");
        drop(store);
        let scripts = self.games[player].scripts.as_ref().expect("scripts");
        let mut driver = scripts.lock().expect("no panic");
        let instance = driver.instance_of(pawn).expect("it runs").to_owned();
        let runtime = driver.runtime_mut();
        let set = runtime.set_variable(&instance, "forward", Script::Float(forward));
        set.expect("it has the variable");
    }

    fn run(&mut self, seconds: f64) {
        for _ in 0..(seconds / HEADLESS_STEP.as_secs_f64()) as usize {
            self.tick();
            for player in 1..=PLAYERS {
                for game in [0, player] {
                    let at = self.place(game, player).expect("it is somewhere");
                    self.lowest = self.lowest.min(at[1]);
                }
            }
        }
    }

    /// Around every player: what the server and the player's machine have wrong.
    fn look(&self, when: &str, town: &Town, everyone: bool) -> usize {
        let mut wrong = 0;
        for player in 1..=PLAYERS {
            let at = self.place(0, player).expect("the server has everyone");
            let near = town.values().filter(|it| flat(**it, at) < NEAR).count();
            let mine = self.place(player, player).expect("possessed");
            println!(
                "{when}: player {player} at [{:.0}, {:.2}, {:.0}], {:.2} m from where they see \
                 themselves; {near} objects near",
                at[0],
                at[1],
                at[2],
                away(at, mine)
            );
            for game in 0..=PLAYERS {
                if game == 0 || game == player || everyone {
                    let off = wrong_around(&self.games[game], town, at);
                    if !off.is_empty() {
                        println!("  machine {game} has {} of them wrong", off.len());
                    }
                    wrong += off.len();
                }
            }
        }
        let loaded: Vec<_> = self.games.iter().map(|it| in_world(it, town)).collect();
        println!(
            "  of {} in the town, in the world of each machine: {loaded:?}",
            town.len()
        );
        wrong
    }
}

#[test]
fn four_players_run_apart_and_meet_again() {
    let out = tempfile::tempdir().expect("a folder");
    let (content, town) = content(out.path(), Vec::new());
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");
    let mut session = Session::open(&content);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(1..=PLAYERS).all(|p| (0..=PLAYERS).all(|g| session.place(g, p).is_some())) {
        assert!(Instant::now() < deadline, "everyone sees everyone");
        session.tick();
    }
    session.run(2.0);
    let mut wrong = session.look("start", &town, true);
    session.slowest = Duration::ZERO;
    let yaws = [0.0, 90.0, 180.0, 270.0];
    for (player, yaw) in (1..).zip(yaws) {
        session.head(player, yaw, 1.0);
    }
    session.run(RUN);
    for (player, yaw) in (1..).zip(yaws) {
        session.head(player, yaw, 0.0);
    }
    session.run(3.0);
    wrong += session.look("apart", &town, false);
    let apart: Vec<_> = (1..=PLAYERS)
        .map(|p| session.place(0, p).unwrap())
        .collect();
    for (player, yaw) in (1..).zip(yaws) {
        session.head(player, yaw + 180.0, 1.0);
    }
    session.run(RUN);
    for (player, yaw) in (1..).zip(yaws) {
        session.head(player, yaw + 180.0, 0.0);
    }
    session.run(3.0);
    wrong += session.look("together", &town, true);
    let clients = session.games[1..].iter();
    let corrections: Vec<_> = clients.map(|it| it.net_status().corrections).collect();
    println!(
        "slowest tick {:.1} ms, lowest player {:.2} m, corrections {corrections:?}",
        session.slowest.as_secs_f64() * 1000.0,
        session.lowest
    );
    for at in &apart {
        assert!(
            flat(*at, [0.0; 3]) > SPEED * RUN * 0.8,
            "they ran apart: {apart:?}"
        );
    }
    assert!(session.lowest > 0.3, "someone fell: {}", session.lowest);
    assert_eq!(wrong, 0, "someone has another town");
}
