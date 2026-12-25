//! The example `voxel_worlds` as a game: its player stands and walks on the
//! Earth it starts on, and is put down on the moon and on the desert planet, as
//! a player who flies there in Play-in-Editor is (`GameControl::land`), to stand
//! and walk there too, each planet's own way up.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use character_plugin::CharacterComponent;
use engine_backend::scene::Transform;
use glam::DVec3;
use installed_plugins as _;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scene_model::attachments::ComponentOwner;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{sources, Ray};
use pulsar_world_registry::pulsar_scene_model;

#[allow(dead_code)]
#[path = "common/blueprint_game.rs"]
mod blueprint_game;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (path, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_name() == ".pulsar" {
            continue;
        }
        if path.is_dir() {
            copy(&path, &to);
        } else {
            std::fs::copy(&path, &to).unwrap();
        }
    }
}

fn player(world: &World) -> Option<Entity> {
    let mut players = world.query::<(&CharacterComponent, &ComponentOwner)>();
    players.next().map(|(_, (_, owner))| owner.entity())
}

fn at(world: &World, object: Entity) -> DVec3 {
    world
        .get::<Transform>(object)
        .unwrap()
        .load()
        .position
        .into()
}

/// How far below `from`, towards `centre`, the ground is.
fn ground(world: &World, from: DVec3, centre: DVec3) -> Option<f64> {
    let down = Ray {
        from,
        way: (centre - from).normalize(),
        reach: 40_000.0,
    };
    let met = sources(world).into_iter().filter_map(|(_, placed)| {
        let ray = placed.source.frame().map_or(down, |at| down.seen_from(&at));
        placed.source.raycast(&ray)
    });
    met.map(|met| met.distance).min_by(f64::total_cmp)
}

/// A planet, and the way out of its middle to where the player walks on it.
struct Planet {
    centre: DVec3,
    radius: f64,
    way: DVec3,
}

/// What a walk on a planet was.
#[derive(Clone, Copy, Debug, Default)]
struct Walk {
    from: DVec3,
    to: DVec3,
    /// How high its middle was over the ground at the end.
    height: f64,
}

#[test]
fn the_player_walks_on_every_planet() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/voxel_worlds");
    let project = tempfile::tempdir().unwrap();
    copy(&example, project.path());
    let out = tempfile::tempdir().unwrap();
    blueprint_game::package_loose(project.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_blocking_level_loads(true);
    let control = game.control().clone();

    let planet = |centre: [f64; 3], radius, way: DVec3| Planet {
        centre: centre.into(),
        radius,
        way: way.normalize(),
    };
    let planets = [
        planet([0.0; 3], 6_371_000.0, DVec3::Y),
        planet(
            [0.0, 15_713_951.0, -13_656_553.0],
            1_737_400.0,
            DVec3::new(0.3, -1.0, 0.5),
        ),
        planet(
            [-33_827_361.0, 40_631_354.0, 36_926_114.0],
            6_371_000.0,
            DVec3::new(1.0, 0.2, -0.4),
        ),
    ];
    /// Ticks to come down and stand, then to walk.
    const STAND: u32 = 300;
    const WALK: u32 = 240;
    /// Off a ledge on the Moon one is seconds in the air.
    const SETTLE: u32 = 240;
    const EACH: u32 = STAND + WALK + SETTLE;
    /// Ticks the planets have to load in, a minute at the least.
    const LOAD: u32 = 15_000;
    let ticks = LOAD + EACH * planets.len() as u32;
    let walks = Arc::new(Mutex::new([Walk::default(); 3]));
    let log = walks.clone();
    let mut tick = 0;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        u64::from(ticks),
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                std::thread::sleep(Duration::from_millis(4));
                let mut store = game.scene_store.write();
                // What draws the game steps its terrain.
                pulsar_world_registry::install_scene_subsystems(&mut store);
                store.simulate();
                let world = &mut store.world;
                let shown = sources(world).into_iter();
                let shown = shown.filter(|(_, placed)| placed.source.frame().is_some());
                if shown.count() < planets.len() {
                    return;
                }
                let (on, step) = ((tick / EACH) as usize, tick % EACH);
                tick += 1;
                let Some(planet) = planets.get(on) else {
                    control.request_quit();
                    return;
                };
                if step == 0 && on > 0 {
                    // Flown here, a little over the ground.
                    let above = planet.centre + planet.way * (planet.radius + 20_000.0);
                    let below = ground(world, above, planet.centre).expect("ground");
                    control.land(above - planet.way * (below - 2.0));
                    return;
                }
                let Some(player) = player(world) else {
                    assert!(on == 0 && step < STAND, "no player");
                    return;
                };
                let here = at(world, player);
                let mut log = log.lock().unwrap();
                if step == STAND {
                    log[on].from = here;
                }
                let walking = (STAND..STAND + WALK).contains(&step);
                let walks = if walking { 1.0 } else { 0.0 };
                let mut characters = world.query_mut::<&mut CharacterComponent>();
                characters.next().unwrap().1.move_input = [0.0, walks];
                if step == STAND + WALK {
                    log[on].to = here;
                }
                if step == EACH - 1 {
                    let up = (here - planet.centre).normalize();
                    log[on].height = ground(world, here + up * 50.0, planet.centre)
                        .map_or(f64::NAN, |below| below - 50.0);
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    for (planet, walk) in ["Earth", "Moon", "Desert"]
        .iter()
        .zip(*walks.lock().unwrap())
    {
        let walked = walk.from.distance(walk.to);
        eprintln!(
            "{planet}: {walked:.1} m, {:.2} m over the ground",
            walk.height
        );
        assert!(walked > 3.0, "{planet}: walked {walked} m");
        assert!(
            (0.5..2.5).contains(&walk.height),
            "{planet}: {} m over the ground",
            walk.height
        );
    }
}
