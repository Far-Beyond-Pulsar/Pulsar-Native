//! The NPC plugin's part of a case (`--npcs`): the server's objects think.
//!
//! They live among houses on level ground. Most stroll about, one in four
//! keeps guard and chases the players it sees. Somebody walks where each
//! player would be, for them to see.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::Transform;
use glam::DVec3;
use npcs_plugin::npcs_component::route::RoutePoint;
use npcs_plugin::npcs_component::{
    navigation, AiControllerComponent, NavAgentComponent, NavmeshComponent, NoticeableComponent,
    PatrolRouteComponent, SensesComponent,
};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{
    ColumnArea, Footing, PlacedSource, Region, SolidColumns, SolidSource, SolidsRegistration,
};
use pulsar_world_registry::pulsar_scene_model::attachments;
use pulsar_world_registry::{attach_value, AttachError};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
                source: town.0.clone(),
            }));
        },
    }
}

/// Make the town, `side` metres a side from the origin, and wait until it can
/// be walked on.
pub fn settle(game: &mut TickLoop, home: Entity, side: f64) -> Result<()> {
    {
        let mut store = game.scene_store.write_traced();
        let world = &mut store.world;
        let here = world.spawn();
        world.insert(here, TownHere(Arc::new(Town)));
        let navmesh = NavmeshComponent {
            size: [side as f32, 20.0, side as f32],
            middle: [side as f32 / 2.0, 0.0, side as f32 / 2.0],
            ..NavmeshComponent::default()
        };
        attach(attach_value(world, home, navmesh))?;
    }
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

fn attach(done: std::result::Result<Entity, AttachError>) -> Result<()> {
    done.map(drop).map_err(|error| error.to_string().into())
}

/// Out of the house `at` may be in: into the street beside it.
pub fn outside(mut at: [f64; 3]) -> [f64; 3] {
    let from_middle = at[0].rem_euclid(BLOCK) - BLOCK / 2.0;
    if from_middle.abs() < HOUSE / 2.0 + 1.0 {
        at[0] += HOUSE;
    }
    at
}

/// Give `object` a mind.
pub fn animate(world: &mut World, object: Entity, number: usize) -> Result<()> {
    let guards = number % 4 == 0;
    if guards {
        attach(attach_value(world, object, round()))?;
    }
    let behavior = if guards { "Guard" } else { "Wander" };
    attach(attach_value(world, object, NavAgentComponent::default()))?;
    attach(attach_value(world, object, SensesComponent::default()))?;
    attach(attach_value(world, object, of_team("NPCs")))?;
    let controller = AiControllerComponent {
        behavior_asset: format!("plugins/NPCs/behaviors/{behavior}.behavior").into(),
        ..AiControllerComponent::default()
    };
    attach(attach_value(world, object, controller))
}

/// Up and down the street.
fn round() -> PatrolRouteComponent {
    let point = |x| RoutePoint {
        position: [x, 0.0, 0.0],
        wait: 1.5,
    };
    PatrolRouteComponent {
        points: vec![point(0.0), point(6.0)].into(),
        ..PatrolRouteComponent::default()
    }
}

fn of_team(team: &str) -> NoticeableComponent {
    NoticeableComponent {
        team: team.into(),
        ..NoticeableComponent::default()
    }
}

/// Somebody NPCs see.
pub fn stand_in(world: &mut World, object: Entity) -> Result<()> {
    attach(attach_value(world, object, of_team("Player")))
}

/// Stop them all where they are.
pub fn stop(world: &mut World) {
    let agents = attachments::enabled_components::<NavAgentComponent>(world);
    let minds = attachments::enabled_components::<AiControllerComponent>(world);
    let agents: Vec<Entity> = agents.map(|(agent, ..)| agent).collect();
    let minds: Vec<Entity> = minds.map(|(mind, ..)| mind).collect();
    for component in minds.into_iter().chain(agents) {
        attachments::set_enabled(world, component, false);
    }
}

pub fn place(world: &World, object: Entity) -> Option<[f64; 3]> {
    let transform = world.get::<Transform>(object)?;
    let place = DVec3::from_array(pulsar_scenedb::SharedCell::load(transform).position);
    Some(place.to_array())
}
