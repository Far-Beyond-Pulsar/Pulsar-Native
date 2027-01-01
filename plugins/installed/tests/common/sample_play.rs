//! Playing a sample of `assets/examples` headless, step by step.

use std::path::Path;
use std::sync::{Arc, Mutex};

use installed_plugins as _;

use engine_backend::scene::{attachments, hierarchy_transform, SceneWorldExt, Transform};
use installed_plugins::gameplay_plugin::interaction::InteractorComponent;
use installed_plugins::input_plugin::keys;
use installed_plugins::ui_editor_plugin::model::ValueClass;
use installed_plugins::ui_editor_plugin::widget_component::WidgetComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;

use super::blueprint_game::package_loose;
use super::session::session;

/// Ticks a step may take before the run is called stuck.
const BUDGET: u64 = 600;

#[derive(Debug, Default)]
pub struct Seen {
    /// The player's character: the pawn, or the 2D level's hero.
    pub position: Option<[f64; 3]>,
    pub won: Option<bool>,
    pub counter: String,
    /// The character has something in front of it to use.
    pub can_use: bool,
}

fn see(game: &TickLoop) -> Seen {
    let mut seen = Seen::default();
    let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
    let store = game.scene_store.read();
    let world = &store.world;
    seen.won = driver.match_result();
    let player = world
        .entity_for("hero")
        .or_else(|| driver.role_entity(PLAYER_CHARACTER_ROLE));
    seen.position = player
        .and_then(|player| world.get::<Transform>(player))
        .map(|transform| transform.load().position.map(f64::from));
    let hud = world.entity_for("rules").and_then(|rules| {
        attachments::instances(world, rules)
            .into_iter()
            .find_map(|c| world.get::<WidgetComponent>(c))
    });
    if let Some(hud) = hud {
        let counter = hud.parameter_value("Counter", ValueClass::Text);
        seen.counter = counter.as_str().unwrap_or_default().to_owned();
    }
    seen.can_use = player.is_some_and(|player| {
        attachments::instances(world, player).into_iter().any(|c| {
            world
                .get::<InteractorComponent>(c)
                .is_some_and(|interactor| interactor.focused.is_some())
        })
    });
    seen
}

/// What a step does as it begins.
#[derive(Clone, Copy)]
pub enum Do {
    Nothing,
    /// Put the player's character on the ground plane at `[x, z]`.
    StandAt([f64; 2]),
    Press(&'static str),
    Release(&'static str),
}

fn key(id: &str) -> i64 {
    match keys::catalog().get(id).expect("a known key").source {
        keys::Source::Keyboard(code) => code,
        other => panic!("not a keyboard key: {other:?}"),
    }
}

fn act(game: &mut TickLoop, action: Do) {
    match action {
        Do::Nothing => {}
        Do::Press(id) => game.publish_input(pulsar_events::builtin::KeyDown { key: key(id) }),
        Do::Release(id) => game.publish_input(pulsar_events::builtin::KeyUp { key: key(id) }),
        Do::StandAt([x, z]) => {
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
    }
}

pub struct Step {
    name: &'static str,
    action: Do,
    /// Ticks to wait even when `done` already holds.
    settle: u64,
    /// Sees what there is now and what there was when the step began.
    done: Box<dyn Fn(&Seen, &Seen) -> bool + Send>,
}

pub fn step(
    name: &'static str,
    action: Do,
    settle: u64,
    done: impl Fn(&Seen, &Seen) -> bool + Send + 'static,
) -> Step {
    Step {
        name,
        action,
        settle,
        done: Box::new(done),
    }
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
            if let Some(next) = &self.current {
                act(game, next.action);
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

/// Where `assets/examples/<sample>` is.
pub fn sample_folder(sample: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/examples")
        .join(sample)
}

/// Package a copy of `assets/examples/<sample>`, changed by `prepare`, and
/// take `steps` in it.
pub fn play(
    sample: &str,
    prepare: impl FnOnce(&Path),
    steps: Vec<Step>,
) -> standalone::HeadlessReport {
    let _one = session();
    // Packaging compiles the classes into the project, so it works on a copy.
    let source = tempfile::tempdir().unwrap();
    copy(&sample_folder(sample), source.path());
    prepare(source.path());
    let out = tempfile::tempdir().unwrap();
    package_loose(source.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    let mut steps = steps.into_iter();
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
        1500,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                installed_plugins::physics_plugin::wait_idle(game.session());
                playing.lock().unwrap().play(game);
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let player = player.lock().unwrap();
    assert!(
        player.current.is_none(),
        "the run ended during \"{}\"",
        player.current.as_ref().map_or("", |step| step.name)
    );
    report
}

/// Throw the three switches of a First Person sample, walk out and see the
/// level start again.
pub fn play_first_person(sample: &str, prepare: impl FnOnce(&Path)) {
    // Where to stand for each switch: just south of it, facing north.
    const SWITCHES: [[f64; 2]; 3] = [[-7.6, -3.5], [7.6, -0.5], [5.0, -6.1]];
    const COUNTS: [&str; 3] = ["Switches 1 / 3", "Switches 2 / 3", "Switches 3 / 3"];
    let mut steps = vec![step("the character stands", Do::Nothing, 60, |now, _| {
        now.position.is_some() && now.counter == "Switches 0 / 3"
    })];
    for (at, count) in SWITCHES.into_iter().zip(COUNTS) {
        steps.push(step(
            "the switch can be used",
            Do::StandAt(at),
            20,
            |now, _| now.can_use,
        ));
        steps.push(step(
            "the switch is thrown",
            Do::Press("Keyboard.KeyE"),
            5,
            move |now, _| now.counter == count,
        ));
        steps.push(step(
            "the key is let go",
            Do::Release("Keyboard.KeyE"),
            5,
            |_, _| true,
        ));
    }
    steps.push(step("the door opens", Do::Nothing, 180, |_, _| true));
    steps.push(step("outside", Do::StandAt([0.0, -12.0]), 1, |now, _| {
        now.won == Some(true)
    }));
    steps.push(step("the level starts again", Do::Nothing, 1, |now, _| {
        now.won.is_none() && now.counter == "Switches 0 / 3"
    }));
    let report = play(sample, prepare, steps);
    assert_eq!(
        report.levels_loaded,
        ["scene/default.level", "scene/default.level"],
        "won, then restarted"
    );
}
