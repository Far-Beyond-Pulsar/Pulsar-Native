//! Digging in a world that two servers share: whichever digs, at the same time
//! or while the other is away, all servers and players have the same ground, and
//! what a game does for a broken block is done once.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use glam::DVec3;
use installed_plugins::voxel_plugin;
use pulsar_game::net::Gateway;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World as SceneWorld};
use serde_json::json;
use voxel_plugin::voxel_component::data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape};
use voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use voxel_plugin::voxel_component::shapes::VoxelBlockForm;
use voxel_plugin::voxel_component::world::{
    append_edits, block_edit, form_material, terrain_world,
};
use voxel_plugin::voxel_component::{
    BlockData, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const EAST: usize = 1;
/// The ground ends here.
const TOP: f64 = 2.0;
/// The edge of a block.
const BLOCK: f64 = 0.1;
/// Small enough that every block is told of by itself.
const RADIUS: f64 = 0.42;

/// A built-in material.
const STONE: u32 = 1;

/// A block, by its place in the plane's grid.
type Block = [i64; 3];

fn write_level(root: &std::path::Path) {
    let ground = [
        component(
            "VoxelTerrainComponent",
            json!(VoxelTerrainComponent::plane(256.0)),
        ),
        component(
            "VoxelTerrainLayersComponent",
            json!(VoxelTerrainLayersComponent::flat(TOP)),
        ),
    ];
    let objects = vec![object("ground", 0.0)];
    let text = level(objects, json!({ "ground": ground }), json!({}));
    write(&root.join("scene/a.level"), &text);
}

fn terrain(world: &SceneWorld) -> Option<(Entity, &VoxelTerrainComponent)> {
    world.query::<&VoxelTerrainComponent>().next()
}

/// How many edits `game` has, and what they come to.
fn journal(game: &TickLoop) -> Option<(usize, u64)> {
    let store = game.scene_store.read_traced();
    let (_, terrain) = terrain(&store.world)?;
    Some((terrain.edits.len(), terrain.edits.digest()))
}

/// The blocks of `game` a hole at `x` reaches, and whether each is there.
fn blocks(game: &TickLoop, x: f64) -> BTreeMap<Block, bool> {
    let mut store = game.scene_store.write_traced();
    let built = wait_for_voxel_worlds(&mut store.world, Duration::from_secs(60));
    assert!(built, "the ground is not built");
    let (entity, _) = terrain(&store.world).expect("in the level");
    let planet = terrain_world(&store.world, entity).expect("built");
    let middle = [x, TOP, 0.0].map(|at| (at / BLOCK).round() as i64);
    let reach = (RADIUS / BLOCK).ceil() as i64 + 1;
    let along = |axis: usize| middle[axis] - reach..=middle[axis] + reach;
    let mut blocks = BTreeMap::new();
    for x in along(0) {
        for y in along(1) {
            for z in along(2) {
                let block = [x, y, z];
                let at = DVec3::from_array(block.map(|n| (n as f64 + 0.5) * BLOCK));
                let (cell, _) = planet.grid().locate(at);
                blocks.insert(block, planet.material(cell) != 0);
            }
        }
    }
    blocks
}

/// The blocks that `game` tells of in its next tick.
fn breaking(game: &TickLoop) -> Vec<Block> {
    let store = game.scene_store.read_traced();
    let terrain = terrain(&store.world);
    let broken = terrain.map_or(&[][..], |(_, it)| it.pending_block_broken());
    let block = |block: &BlockData| {
        assert_eq!(block.count, 1, "each is told of by itself");
        [block.x, block.y, block.z].map(|at| (at / BLOCK).floor() as i64)
    };
    broken.iter().map(block).collect()
}

fn tick(game: &mut TickLoop) -> Vec<Block> {
    let broken = breaking(game);
    game.tick_once();
    assert!(breaking(game).is_empty(), "the tick told of them");
    // As a dedicated server does.
    let mut store = game.scene_store.write_traced();
    pulsar_world_registry::install_scene_subsystems(&mut store);
    store.simulate();
    broken
}

struct Play {
    gateway: Gateway,
    /// By [`WEST`] and [`EAST`]; `None`: it is away.
    servers: [Option<TickLoop>; 2],
    players: Vec<TickLoop>,
    /// The blocks each server told its game of, as often as it did.
    broke: [Vec<Block>; 2],
    /// How many edits there are.
    edits: usize,
    /// Last: another test may begin when it is gone.
    shared: Shared,
}

impl Play {
    /// Both servers and a player.
    fn new() -> Self {
        let shared = Shared::new(write_level);
        let mut play = Self {
            gateway: shared.gateway(),
            servers: ["west", "east"].map(|zone| Some(shared.server(zone))),
            players: Vec::new(),
            broke: Default::default(),
            edits: 0,
            shared,
        };
        play.until("the gateway finds both", |play| {
            play.gateway.status().zones == 2
        });
        play.join();
        play
    }

    fn join(&mut self) {
        self.players.push(self.shared.player(&self.gateway));
    }

    fn games(&self) -> impl Iterator<Item = &TickLoop> {
        self.servers.iter().flatten().chain(&self.players)
    }

    fn tick(&mut self) {
        for (game, broke) in self.servers.iter_mut().zip(&mut self.broke) {
            broke.extend(game.iter_mut().flat_map(tick));
        }
        for game in &mut self.players {
            tick(game);
        }
        assert!(self.gateway.step(), "the gateway goes on");
        std::thread::sleep(Duration::from_millis(2));
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            let journals: Vec<_> = self.games().map(journal).collect();
            assert!(Instant::now() < end, "never {what}: {journals:?}");
            self.tick();
        }
    }

    /// Until the stores of the servers have what is there now.
    fn rest(&mut self) {
        let end = Instant::now() + Duration::from_secs(2);
        self.until("it is kept", |_| Instant::now() > end);
    }

    /// The server `zone` digs a hole at `x`.
    fn dig(&mut self, zone: usize, x: f64) {
        let hole = VoxelBrushEdit {
            center: [x, TOP, 0.0],
            radius: RADIUS,
            shape: VoxelBrushShape::Sphere,
            op: VoxelBrushOp::Remove,
            material: 0,
            height: 0.0,
        };
        self.with_ground(zone, |world, entity| {
            append_edits(world, entity, vec![hole]).expect("a server digs");
        });
        self.edits += 1;
    }

    /// The server `zone` puts a block in the form `form` on the ground at `x`.
    fn put(&mut self, zone: usize, x: f64, form: VoxelBlockForm) {
        self.with_ground(zone, |world, entity| {
            let block = form_material(world, entity, STONE, form, 0, false);
            let grid = *terrain_world(world, entity).expect("built").grid();
            let edit = block_edit(&grid, over(x), block.expect("there is a number"));
            append_edits(world, entity, vec![edit]).expect("a server builds");
        });
        self.edits += 1;
    }

    fn with_ground(&mut self, zone: usize, change: impl FnOnce(&mut SceneWorld, Entity)) {
        let game = self.servers[zone].as_ref().expect("it is there");
        let mut store = game.scene_store.write_traced();
        let (entity, _) = terrain(&store.world).expect("in the level");
        change(&mut store.world, entity);
    }

    /// The number of the block on the ground at each of `placed`, the same for
    /// every server and player. It has its form.
    #[track_caller]
    fn numbers(&self, placed: &[(f64, VoxelBlockForm)]) -> Vec<u32> {
        let of = |game: &TickLoop| -> Vec<u32> {
            let store = game.scene_store.read_traced();
            let (entity, _) = terrain(&store.world).expect("in the level");
            let planet = terrain_world(&store.world, entity).expect("built");
            let number = |(x, form): &(f64, VoxelBlockForm)| {
                let number = planet.material(planet.grid().locate(over(*x)).0);
                assert_eq!(planet.shapes().of(number), form.placed(0, false), "{x}");
                number
            };
            placed.iter().map(number).collect()
        };
        let mut all = self.games().map(of);
        let first = all.next().expect("a server is there");
        assert!(all.all(|other| other == first), "other blocks");
        first
    }

    /// Until every server and player has all edits: they come to the same, and
    /// so does the ground around these places. Returns the blocks each server
    /// broke since the last call.
    #[track_caller]
    fn agree(&mut self, places: &[f64]) -> [Vec<Block>; 2] {
        let count = self.edits;
        self.until("they have the same edits", |play| {
            let mut journals = play.games().map(journal);
            let first = journals.next().expect("a server is there");
            first.is_some_and(|(edits, _)| edits == count) && journals.all(|it| it == first)
        });
        for x in places {
            let mut all = self.games().map(|game| blocks(game, *x));
            let first = all.next().expect("a server is there");
            assert!(all.all(|other| other == first), "other ground at {x}");
        }
        // The ground is built and what broke is counted: tell of it.
        (0..3).for_each(|_| self.tick());
        std::mem::take(&mut self.broke)
    }

    /// Which blocks are there around `x` on some server.
    fn solid(&self, x: f64) -> BTreeSet<Block> {
        let all = blocks(self.games().next().expect("a server"), x);
        let solid = all.into_iter().filter(|(_, is_solid)| *is_solid);
        solid.map(|(block, _)| block).collect()
    }
}

/// Within the block on the ground at `x`.
fn over(x: f64) -> DVec3 {
    DVec3::new(x + BLOCK / 2.0, TOP + BLOCK / 2.0, BLOCK / 2.0)
}

/// `told` as a set, when nothing is in it twice.
#[track_caller]
fn once(told: &[Block]) -> BTreeSet<Block> {
    let set: BTreeSet<_> = told.iter().copied().collect();
    assert_eq!(set.len(), told.len(), "a block broke twice");
    set
}

#[test]
fn servers_that_dig_at_once_have_the_same_ground() {
    let mut play = Play::new();
    play.agree(&[]);
    // Over each other at the edge, and each for itself.
    let (west, east) = ([-0.2, -12.0], [0.2, 12.0]);
    let places = [west, east].concat();
    let before = places.iter().map(|x| play.solid(*x));
    let before: BTreeSet<Block> = before.flatten().collect();
    for n in 0..2 {
        play.dig(WEST, west[n]);
        play.dig(EAST, east[n]);
    }
    let told = play.agree(&places);
    let after: BTreeSet<Block> = places.iter().flat_map(|x| play.solid(*x)).collect();
    let gone: BTreeSet<Block> = before.difference(&after).copied().collect();

    let [by_west, by_east] = told.each_ref().map(|told| once(told));
    let all: BTreeSet<Block> = by_west.union(&by_east).copied().collect();
    assert_eq!(all, gone, "every block that is gone was told of");
    // Both broke these before either could know of the other.
    let both: Vec<_> = by_west.intersection(&by_east).collect();
    println!(
        "{} blocks broke, {} on both servers",
        gone.len(),
        both.len()
    );
    assert!(
        both.iter().all(|[x, ..]| (-3..3).contains(x)),
        "only where the holes meet: {both:?}"
    );
}

#[test]
fn a_block_breaks_once_on_the_server_that_dug() {
    let mut play = Play::new();
    play.agree(&[]);
    let places = [-0.2, 0.2];
    let mut before = play.solid(places[WEST]);
    before.extend(play.solid(places[EAST]));
    let mut broken = BTreeSet::new();
    for (zone, other) in [(WEST, EAST), (EAST, WEST)] {
        play.dig(zone, places[zone]);
        let told = play.agree(&places);
        assert!(told[other].is_empty(), "the other one did not dig");
        let new = once(&told[zone]);
        assert!(!new.is_empty());
        assert!(broken.is_disjoint(&new), "a block broke twice");
        broken.extend(new);
    }
    let mut after = play.solid(places[WEST]);
    after.extend(play.solid(places[EAST]));
    assert_eq!(
        before.difference(&after).copied().collect::<BTreeSet<_>>(),
        broken
    );
}

#[test]
fn a_server_that_was_away_and_a_late_player_have_the_same_ground() {
    let mut play = Play::new();
    play.dig(EAST, 0.2);
    play.agree(&[0.2]);
    play.rest();
    for (away, digs, x) in [(EAST, WEST, -0.2), (WEST, EAST, 0.6)] {
        play.servers[away] = None;
        play.dig(digs, x);
        play.dig(digs, x * 20.0);
        // The player hears of it without the one who is away.
        play.agree(&[0.2, x, x * 20.0]);
        let zone = ["west", "east"][away];
        play.servers[away] = Some(play.shared.server(zone));
        let told = play.agree(&[0.2, x, x * 20.0]);
        assert!(told.iter().all(Vec::is_empty), "nobody dug since: {told:?}");
        play.join();
        play.agree(&[0.2, x, x * 20.0]);
        // Who came back digs on.
        play.dig(away, 5.0 * x);
        let told = play.agree(&[5.0 * x]);
        assert!(told[digs].is_empty() && !once(&told[away]).is_empty());
        play.rest();
    }
}

/// Two servers put blocks of shapes the level does not have at the same time: on
/// every copy each block has the shape it was given, and the same number.
#[test]
fn shapes_that_servers_place_at_once_are_the_same_everywhere() {
    let mut play = Play::new();
    play.agree(&[]);
    let (slab, stairs, post) = (
        VoxelBlockForm::Slab,
        VoxelBlockForm::Stairs,
        VoxelBlockForm::Post,
    );
    // Each its own, and one of both.
    let placed = [(-1.0, slab), (1.0, stairs), (-2.0, post), (2.0, post)];
    for (x, form) in placed {
        play.put(if x < 0.0 { WEST } else { EAST }, x, form);
    }
    let places = placed.map(|(x, _)| x);
    let check = |play: &mut Play| {
        play.agree(&places);
        let blocks = play.numbers(&placed);
        assert_eq!(blocks[2], blocks[3], "one shape has one number");
        blocks
    };
    let blocks = check(&mut play);
    // Who comes later has them, too: a player, and a server from its store.
    play.join();
    assert_eq!(check(&mut play), blocks);
    play.rest();
    play.servers[EAST] = None;
    play.servers[EAST] = Some(play.shared.server("east"));
    assert_eq!(check(&mut play), blocks);
}
