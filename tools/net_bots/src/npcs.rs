//! The NPC plugin's part of a case (`--npcs`): the servers' objects think.
//!
//! They live among houses on level ground. Most stroll about, one in four
//! keeps guard and chases the players it sees. Somebody walks where each
//! player would be, for them to see.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt as _, SpawnObject};
use npcs_plugin::npcs_component::{self, navigation, AiControllerComponent, NavAgentComponent};
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{
    ColumnArea, Footing, PlacedSource, Region, SolidColumns, SolidSource, SolidsRegistration,
};
use pulsar_world_registry::instances::{attach_component, ComponentPayload};
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::server::open_project;
use crate::Result;

/// Metres from one house to the next, and how large one is.
const BLOCK: f64 = 40.0;
const HOUSE: f64 = 12.0;
/// How long the ground gets to be read.
const GROUND_DEADLINE: Duration = Duration::from_secs(120);

/// Level ground with a house in the middle of each block.
struct Town;

impl SolidSource for Town {
    fn columns(&self, area: &ColumnArea, out: &mut SolidColumns) -> bool {
        self.footing(area, out) == Footing::Known
    }

    fn footing(&self, area: &ColumnArea, out: &mut SolidColumns) -> Footing {
        for (column, at) in area.centres() {
            let housed = at.iter().all(|at| {
                let from_middle = at.rem_euclid(BLOCK) - BLOCK / 2.0;
                from_middle.abs() < HOUSE / 2.0
            });
            out.add(column, f64::NEG_INFINITY, if housed { 4.0 } else { 0.0 });
        }
        Footing::Known
    }

    fn changes(&self, cursor: u64, _: &mut Vec<Region>) -> u64 {
        cursor
    }
}

struct TownHere(Arc<Town>);

pulsar_world_registry::inventory::submit! {
    SolidsRegistration {
        origin: env!("CARGO_PKG_NAME"),
        name: "net_bots.town",
        sources: |world, out| {
            out.extend(world.query::<&TownHere>().map(|(entity, town)| PlacedSource {
                id: entity.bits(),
                of: None,
                source: town.0.clone(),
            }));
        },
    }
}

/// A component as a level has it: its class and its values.
pub type Component = (&'static str, Value);

/// Build the town.
pub fn build(world: &mut World) {
    let here = world.spawn();
    world.insert(here, TownHere(Arc::new(Town)));
}

/// What can be walked on, `side` metres a side from the origin, for an object
/// at the origin. Its tiles are read from `file`, or built when that is empty.
pub fn navmesh(side: f64, file: &str) -> Component {
    let navmesh = json!({
        "size": [side, 20.0, side],
        "middle": [side / 2.0, 0.0, side / 2.0],
        "tiles_asset": file,
    });
    ("NavmeshComponent", navmesh)
}

/// Build the town's navmesh and write it into the project at `root`, as the
/// editor does before a game is packaged: each server reads it when it starts.
/// Returns the file's name in the project.
pub fn ship(side: f64, root: &Path) -> Result<String> {
    open_project(root);
    let mut game = TickLoop::new(TickMode::Fixed { dt: Duration::ZERO }, 1);
    {
        let world = &mut game.scene_store.write_traced().world;
        build(world);
        let home = world
            .spawn_object(SpawnObject::new("Navmesh"))
            .map_err(|error| error.to_string())?;
        attach(world, home, [navmesh(side, "")])?;
    }
    settle(&mut game)?;
    let written = npcs_component::build::save(&mut game.scene_store.write_traced().world);
    Ok(written
        .into_iter()
        .next()
        .ok_or("the navmesh was not written")?)
}

/// Wait until the town can be walked on.
pub fn settle(game: &mut TickLoop) -> Result<()> {
    let until = Instant::now() + GROUND_DEADLINE;
    loop {
        game.tick_once();
        let store = game.scene_store.read_traced();
        let ready = |world: &World| {
            navigation::of(world).is_some_and(|navigation| !navigation.read().is_arriving())
        };
        if ready(&store.world) {
            return Ok(());
        }
        if Instant::now() > until {
            return Err("the navmesh was not built in time".into());
        }
        drop(store);
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub fn attach(
    world: &mut World,
    object: Entity,
    components: impl IntoIterator<Item = Component>,
) -> Result<()> {
    for (class, values) in components {
        let spec = attachments::NewInstance::new(class);
        attach_component(world, object, spec, ComponentPayload::Json(values))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Out of the house `at` may be in: into the street beside it.
pub fn outside(mut at: [f64; 3]) -> [f64; 3] {
    let from_middle = at[0].rem_euclid(BLOCK) - BLOCK / 2.0;
    if from_middle.abs() < HOUSE / 2.0 + 1.0 {
        at[0] += HOUSE;
    }
    at
}

/// What gives the NPC `number` a mind. A guard goes up and down the street.
pub fn mind(number: usize) -> Vec<Component> {
    let guards = number.is_multiple_of(4);
    let behavior = if guards { "Guard" } else { "Wander" };
    let behavior = format!("plugins/NPCs/behaviors/{behavior}.behavior");
    let mut mind = vec![
        ("NavAgentComponent", json!({})),
        ("SensesComponent", json!({})),
        of_team("NPCs"),
        (
            "AiControllerComponent",
            json!({ "behavior_asset": behavior }),
        ),
    ];
    if guards {
        let point = |x: f64| json!({ "position": [x, 0.0, 0.0], "wait": 1.5 });
        let round = json!({ "points": [point(0.0), point(6.0)] });
        mind.push(("PatrolRouteComponent", round));
    }
    mind
}

/// Somebody of `team`, for NPCs to notice.
pub fn of_team(team: &str) -> Component {
    ("NoticeableComponent", json!({ "team": team }))
}

/// Stop them all where they are.
pub fn stop(world: &mut World) {
    let agents = attachments::enabled_components::<NavAgentComponent>(world);
    let minds = attachments::enabled_components::<AiControllerComponent>(world);
    let agents: Vec<Entity> = agents.map(|(agent, ..)| agent).collect();
    #[expect(
        clippy::needless_collect,
        reason = "the query borrows the world the loop changes"
    )]
    let minds: Vec<Entity> = minds.map(|(mind, ..)| mind).collect();
    for component in minds.into_iter().chain(agents) {
        attachments::set_enabled(world, component, false);
    }
}
