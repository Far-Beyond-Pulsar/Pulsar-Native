//! The `assets/examples/coin_run` sample game, packaged and played headless to
//! the end: the title and options menus work, two steps into the lava cost a life and the character respawns,
//! five coins win the match and the level starts again.

use std::path::Path;
use std::sync::{Arc, Mutex};

use installed_plugins as _;
use installed_plugins::audio_plugin::audio_component::system;
use installed_plugins::character_plugin::CharacterComponent;

use engine_backend::scene::{attachments, hierarchy_transform, SceneWorldExt, Transform};
use installed_plugins::gameplay_plugin::health::HealthComponent;
use installed_plugins::ui_editor_plugin::model::{NodeId, ValueClass, WidgetId};
use installed_plugins::ui_editor_plugin::widget_component::events::{
    queue_button_event, ButtonPhase,
};
use installed_plugins::ui_editor_plugin::widget_component::WidgetComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_events::builtin::{KeyDown, KeyUp};
use pulsar_game::game_control::InputMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;
use pulsar_world_registry::pulsar_scene_model::presentation;

use crate::common::blueprint_game::package_loose;
use crate::common::session::session;

/// Where the level puts the coins, on the ground plane.
const COINS: [[f64; 2]; 5] = [
    [0.0, 6.0],
    [-8.0, 2.0],
    [8.0, 2.0],
    [-6.0, -9.0],
    [6.0, -10.0],
];
const START: [f64; 2] = [0.0, 12.0];
const LAVA: [f64; 2] = [0.0, -3.0];
/// Ticks a step may take before the run is called stuck.
const BUDGET: u64 = 600;
/// `ui/Menu.widget` and its buttons.
const MENU: &str = "c0111a00-0000-4000-8000-0000000000f1";
// A button is named by its node ids from the widget's root down.
const PLAY: &[u32] = &[1, 2, 3, 5];
const OPTIONS: &[u32] = &[1, 2, 3, 7];
const VSYNC: &[u32] = &[1, 11, 12, 16];
const LOOK_SPEED: &[u32] = &[1, 11, 12, 63];
const INVERT_LOOK: &[u32] = &[1, 11, 12, 65];
const RESUME: &[u32] = &[1, 28, 29, 31];
const SAVE: &[u32] = &[1, 28, 29, 33];
const LOAD: &[u32] = &[1, 28, 29, 35];
const SLOT_1: &[u32] = &[1, 42, 43, 45];
const REPLACE: &[u32] = &[1, 55, 56, 59];
const KEEP: &[u32] = &[1, 55, 56, 61];
/// The `P` key (`pulsar_events::keycodes`).
const PAUSE_KEY: i64 = 34;

#[derive(Debug, Default)]
struct Seen {
    pawn: Option<u64>,
    position: [f64; 3],
    health: Option<f32>,
    coins: i64,
    lives: i64,
    result: Option<bool>,
    coins_text: String,
    message: String,
    /// Which of the menu's panels shows.
    title_menu: bool,
    options_menu: bool,
    menu_input: bool,
    pause_menu: bool,
    slots_menu: bool,
    replace_menu: bool,
    slot_1: String,
    replace_detail: String,
    /// When the save in slot 1 was made.
    saved: Option<std::time::SystemTime>,
    pause_status: String,
    paused: bool,
    vsync: Option<bool>,
    /// The degrees of yaw and pitch for one unit of the player's look.
    look: Option<[f32; 2]>,
    /// The sounds that are playing.
    sounds: usize,
    /// How the last coin is turned, while it lies there.
    coin_turn: Option<[f64; 3]>,
}

fn see(game: &TickLoop) -> Seen {
    let mut seen = Seen::default();
    let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
    let store = game.scene_store.read();
    let world = &store.world;
    seen.result = driver.match_result();
    seen.menu_input = game.control().input_mode() == InputMode::Ui;
    seen.vsync = game.control().vsync();
    let menu = world.entity_for("menu").and_then(|menu| {
        attachments::instances(world, menu)
            .into_iter()
            .find_map(|c| world.get::<WidgetComponent>(c))
    });
    if let Some(menu) = menu {
        let shows =
            |name: &str| menu.parameter_value(name, ValueClass::Choice).as_str() == Some("visible");
        seen.title_menu = shows("Main");
        seen.options_menu = shows("Options");
        seen.pause_menu = shows("Pause");
        seen.slots_menu = shows("Slots");
        seen.replace_menu = shows("Confirm");
        let text = |name: &str| {
            let value = menu.parameter_value(name, ValueClass::Text);
            value.as_str().unwrap_or_default().to_owned()
        };
        seen.pause_status = text("PauseStatus");
        seen.slot_1 = text("Slot1");
        seen.replace_detail = text("ConfirmDetail");
    }
    seen.saved = game.save_store().and_then(|saves| {
        let file = std::fs::metadata(saves.dir().join("slot1.save"));
        file.and_then(|file| file.modified()).ok()
    });
    seen.paused = presentation::get(world).is_some_and(|p| p.game_paused());
    if let Some(pawn) = driver.role_entity(PLAYER_CHARACTER_ROLE) {
        if driver.possessed_pawn() == Some(pawn) {
            seen.pawn = Some(pawn.bits());
        }
        if let Some(transform) = world.get::<Transform>(pawn) {
            seen.position = transform.load().position.map(f64::from);
        }
        seen.look = attachments::instances(world, pawn)
            .into_iter()
            .find_map(|c| world.get::<CharacterComponent>(c))
            .map(|character| character.look_degrees_per_unit);
        seen.health = attachments::instances(world, pawn)
            .into_iter()
            .find_map(|c| world.get::<HealthComponent>(c).map(|h| h.health));
    }
    let Some(rules) = world.entity_for("rules") else {
        return seen;
    };
    if let Some(id) = driver.instance_of(rules) {
        let int = |name: &str| match driver.runtime().variable(id, name) {
            Some(Script::Int(value)) => *value,
            _ => -1,
        };
        seen.coins = int("coins");
        seen.lives = int("lives");
    }
    let hud = attachments::instances(world, rules)
        .into_iter()
        .find_map(|c| world.get::<WidgetComponent>(c));
    if let Some(hud) = hud {
        let text = |name: &str| {
            let value = hud.parameter_value(name, ValueClass::Text);
            value.as_str().unwrap_or_default().to_owned()
        };
        seen.coins_text = text("Coins");
        seen.message = text("Message");
    }
    seen.sounds = system::stats(game.session().scope()).map_or(0, |stats| stats.playing);
    let store = game.scene_store.read();
    seen.coin_turn = store
        .world
        .entity_for("coin_5")
        .and_then(|coin| store.world.get::<Transform>(coin))
        .map(|transform| transform.load().rotation.map(f64::from));
    drop(store);
    seen
}

/// Put the player's character on the ground plane at `[x, z]`, as high as it
/// stands.
fn walk_to(game: &mut TickLoop, [x, z]: [f64; 2]) {
    let pawn = game
        .scripts
        .as_ref()
        .expect("scripting")
        .lock()
        .unwrap()
        .role_entity(PLAYER_CHARACTER_ROLE)
        .expect("a character");
    let store = game.scene_store.write();
    let mut pose = store
        .world
        .get::<Transform>(pawn)
        .expect("a transform")
        .load();
    pose.position[0] = x as _;
    pose.position[2] = z as _;
    hierarchy_transform::set_world_transform(&store.world, pawn, pose);
}

/// Click a button of the menu, as the pointer or a gamepad would.
fn click(game: &mut TickLoop, button: &[u32]) {
    let key: Vec<NodeId> = button.iter().copied().map(NodeId).collect();
    let widget = WidgetId::parse(MENU).expect("the menu's id");
    let mut store = game.scene_store.write();
    let menu = store.world.entity_for("menu").expect("the menu object");
    let component = attachments::instances(&store.world, menu)
        .into_iter()
        .find(|c| store.world.get::<WidgetComponent>(*c).is_some())
        .expect("the menu's widget");
    queue_button_event(
        &mut store.world,
        component,
        &widget,
        &key,
        ButtonPhase::Clicked,
    );
}

/// One step of the playthrough: where to go first, and what has to happen
/// before the next step begins.
struct Step {
    name: String,
    go: Option<[f64; 2]>,
    /// The menu button to click first.
    press: Option<&'static [u32]>,
    /// The key to tap first.
    key: Option<i64>,
    /// Ticks to wait even when `done` already holds.
    settle: u64,
    done: Box<dyn Fn(&Seen, &Seen) -> bool + Send>,
}

fn step(
    name: impl Into<String>,
    go: Option<[f64; 2]>,
    settle: u64,
    done: impl Fn(&Seen, &Seen) -> bool + Send + 'static,
) -> Step {
    Step {
        name: name.into(),
        go,
        press: None,
        key: None,
        settle,
        done: Box::new(done),
    }
}

fn press(
    name: &str,
    button: &'static [u32],
    done: impl Fn(&Seen, &Seen) -> bool + Send + 'static,
) -> Step {
    Step {
        press: Some(button),
        ..step(name, None, 1, done)
    }
}

fn tap(name: &str, key: i64, done: impl Fn(&Seen, &Seen) -> bool + Send + 'static) -> Step {
    Step {
        key: Some(key),
        ..step(name, None, 1, done)
    }
}

/// Pause, try the lava while nothing moves, and go on.
fn pause_and_resume() -> [Step; 4] {
    [
        tap("P pauses", PAUSE_KEY, |now, _| {
            now.paused && now.pause_menu && now.menu_input
        }),
        step(
            "the lava waits while paused",
            Some(LAVA),
            30,
            |now, before| now.paused && now.health == before.health,
        ),
        step("back out of the lava", Some(START), 2, |now, _| now.paused),
        press("resume", RESUME, |now, _| {
            !now.paused && !now.pause_menu && !now.menu_input
        }),
    ]
}

/// The playthrough. `done` sees what there is now and what there was when the
/// step began.
fn playthrough() -> Vec<Step> {
    let mut steps = vec![
        step("the title menu is up", None, 5, |now, _| {
            now.title_menu && !now.options_menu && now.menu_input
        }),
        press("the options open", OPTIONS, |now, _| {
            now.options_menu && !now.title_menu
        }),
        press("vsync is turned off", VSYNC, |now, _| {
            now.vsync == Some(false)
        }),
        press("the view turns faster", LOOK_SPEED, |now, _| {
            now.options_menu
        }),
        press("looking up and down is inverted", INVERT_LOOK, |now, _| {
            now.options_menu
        }),
        press("play", PLAY, |now, _| {
            !now.title_menu && !now.options_menu && !now.menu_input
        }),
        step("the character stands", None, 60, |now, _| {
            now.pawn.is_some() && now.health == Some(100.0) && now.lives == 3
        }),
        step("the character looks as chosen", None, 1, |now, _| {
            now.look == Some([-2.0, -2.0])
        }),
        step("the lava burns", Some(LAVA), 1, |now, _| {
            now.health == Some(50.0)
        }),
        step("out of the lava", Some(START), 30, |now, _| {
            now.health == Some(50.0)
        }),
        step("the lava kills", Some(LAVA), 1, |now, _| now.lives == 2),
        step("the character respawns", None, 1, |now, before| {
            now.pawn.is_some()
                && now.pawn != before.pawn
                && now.health == Some(100.0)
                && (now.position[2] - START[1]).abs() < 0.5
        }),
        step("the new character stands", None, 30, |now, _| {
            now.look == Some([-2.0, -2.0])
        }),
        step("the coins turn", None, 10, |now, before| {
            now.coin_turn.is_some() && now.coin_turn != before.coin_turn
        }),
    ];
    steps.extend(pause_and_resume());
    for (index, coin) in COINS.into_iter().enumerate() {
        let count = index as i64 + 1;
        steps.push(step(
            format!("coin {count}"),
            Some(coin),
            // The first coin's sound is asked for before it has ended.
            if count == 1 { 0 } else { 10 },
            move |now, _| {
                now.coins == count
                    && now.coins_text == format!("Coins {count} / 5")
                    && (count != 1 || now.sounds > 0)
            },
        ));
        if count == 2 {
            steps.extend([
                tap("pause to save", PAUSE_KEY, |now, _| {
                    now.paused && now.pause_menu
                }),
                press("the slots open", SAVE, |now, _| {
                    now.slots_menu && now.slot_1 == "Slot 1: empty"
                }),
                press("the game is saved", SLOT_1, |now, _| {
                    now.pause_menu && now.pause_status == "Game saved."
                }),
                press("the slots open again", SAVE, |now, _| {
                    now.slots_menu && now.slot_1.ends_with(" 0 min played")
                }),
                press("replacing a save asks first", SLOT_1, |now, before| {
                    now.replace_menu
                        && !now.slots_menu
                        && now.saved == before.saved
                        && before.slot_1 == now.replace_detail.replace("It holds", "Slot 1:")
                }),
                press("the save is kept", KEEP, |now, before| {
                    now.slots_menu && !now.replace_menu && now.saved == before.saved
                }),
                press("it asks again", SLOT_1, |now, _| now.replace_menu),
                press("the save is replaced", REPLACE, |now, before| {
                    now.pause_menu && now.pause_status == "Game saved." && now.saved > before.saved
                }),
                press("resume after saving", RESUME, |now, _| !now.paused),
            ]);
        }
        if count == 3 {
            steps.extend([
                tap("pause to load", PAUSE_KEY, |now, _| {
                    now.paused && now.pause_menu
                }),
                press("the slots open to load", LOAD, |now, _| now.slots_menu),
                press("the saved game is back", SLOT_1, |now, _| {
                    now.coins == 2
                        && now.lives == 2
                        && !now.paused
                        && !now.slots_menu
                        && !now.pause_menu
                        && !now.menu_input
                        && now.pawn.is_some()
                }),
                step("the loaded character stands", Some(START), 30, |_, _| true),
                step("coin 3 again", Some(COINS[2]), 10, |now, _| now.coins == 3),
            ]);
        }
    }
    steps.push(step("the match is won", None, 1, |now, _| {
        now.result == Some(true) && now.message == "You win!"
    }));
    steps.push(step("the level starts again", None, 1, |now, _| {
        now.result.is_none()
            && now.coins == 0
            && now.lives == 3
            && now.pawn.is_some()
            && now.title_menu
    }));
    steps
}

struct Player {
    steps: std::vec::IntoIter<Step>,
    current: Option<Step>,
    began: u64,
    tick: u64,
    before: Seen,
}

impl Player {
    fn play(&mut self, game: &mut TickLoop) {
        self.tick += 1;
        let Some(current) = &self.current else {
            return;
        };
        let now = see(game);
        let waited = self.tick - self.began;
        if waited >= current.settle && (current.done)(&now, &self.before) {
            self.current = self.steps.next();
            self.began = self.tick;
            self.before = now;
            if let Some(to) = self.current.as_ref().and_then(|step| step.go) {
                walk_to(game, to);
            }
            if let Some(button) = self.current.as_ref().and_then(|step| step.press) {
                click(game, button);
            }
            if let Some(key) = self.current.as_ref().and_then(|step| step.key) {
                game.publish_input(KeyDown { key });
                game.publish_input(KeyUp { key });
            }
            return;
        }
        assert!(waited < BUDGET, "stuck at \"{}\": {now:?}", current.name);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            // Not what an editor session left behind.
            if entry.file_name() != "target" {
                copy(&entry.path(), &target);
            }
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn coin_run_is_played_to_the_end() {
    let _one = session();
    // Packaging compiles the classes into the project, so it works on a copy.
    let source = tempfile::tempdir().unwrap();
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/coin_run"),
        source.path(),
    );
    // A packaged game keeps the player's files in their data folder, under its
    // name. Its own name keeps this run apart from a Coin Run played here.
    let project = source.path().join("Pulsar.toml");
    let named = std::fs::read_to_string(&project).unwrap().replacen(
        "\"Coin Run\"",
        &format!("\"Coin Run test {}\"", std::process::id()),
        1,
    );
    std::fs::write(&project, named).unwrap();
    let out = tempfile::tempdir().unwrap();
    package_loose(source.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    let saves = tempfile::tempdir().unwrap();
    game.set_save_dir(saves.path());
    let mut steps = playthrough().into_iter();
    let player = Arc::new(Mutex::new(Player {
        current: steps.next(),
        steps,
        began: 0,
        tick: 0,
        before: Seen::default(),
    }));
    let playing = Arc::clone(&player);
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        // Enough for every wait in the game's rules, and then some.
        2500,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                installed_plugins::physics_plugin::wait_idle(game.session());
                playing.lock().unwrap().play(game);
            })),
        },
    )
    .expect("the headless run completes");
    let data = pulsar_game::save::SaveStore::of_content(&content);
    if let Some(data) = data.dir().parent() {
        let _ = std::fs::remove_dir_all(data);
    }
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let player = player.lock().unwrap();
    assert!(
        player.current.is_none(),
        "the run ended during \"{}\"",
        player.current.as_ref().map_or("", |step| &step.name)
    );
    assert_eq!(
        report.levels_loaded,
        [
            "scene/default.level",
            "scene/default.level",
            "scene/default.level"
        ],
        "a game loaded, then won and restarted"
    );
}
