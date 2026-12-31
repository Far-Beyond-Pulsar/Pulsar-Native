//! What stands for far places while a level plays: each object is to be seen,
//! as itself or in one stand-in.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use engine_backend::scene::shown::publish;
use helio_component::asset_component::{AssetComponentRegistration, AssetKind};
use pulsar_scene_model::NotShown;
use pulsar_scenedb::Entity;

use super::*;

thread_local! {
    /// The assets that are loaded so far; `None`: all are.
    static LOADED: RefCell<Option<HashSet<String>>> = const { RefCell::new(None) };
}

fn is_loaded(asset: &str) -> bool {
    LOADED.with_borrow(|loaded| loaded.as_ref().is_none_or(|it| it.contains(asset)))
}

pulsar_plugins::inventory::submit! {
    ContentRegistration {
        origin: "engine:level_streaming_test",
        name: "test.pieces",
        of: |world, object| {
            let mut all: Vec<engine_backend::scene::content::Triangles> = Vec::new();
            for piece in pieces_of(world, object) {
                if !is_loaded(&piece.asset) {
                    return Content::Arriving;
                }
                if !piece.asset.contains("lost") {
                    all.push(Arc::new(|_| {}));
                }
            }
            Content::There(all)
        },
    }
}

pulsar_plugins::inventory::submit! {
    AssetComponentRegistration {
        origin: "engine:level_streaming_test",
        asset_kind: AssetKind::Mesh,
        class_name: "StreamingPiece",
        value_for: |path| Box::new(StreamingPiece { asset: path.to_owned(), radius: 1.0 }),
    }
}

fn pieces_of(world: &World, object: Entity) -> Vec<&StreamingPiece> {
    let instances = attachments::instances(world, object).into_iter();
    instances.filter_map(|it| world.get(it)).collect()
}

/// A level that plays with its squares.
struct Play {
    world: World,
    streaming: LevelStreaming,
    project: PathBuf,
    /// Every box and where it is.
    boxes: Vec<(String, [f64; 3])>,
    by_place: HashMap<[i64; 3], usize>,
    /// The places in each stand-in, from its corner.
    lists: HashMap<String, Vec<[f64; 3]>>,
    now: Vec<StreamingSource>,
}

/// A centimetre apart is another place.
fn rounded(at: [f64; 3]) -> [i64; 3] {
    at.map(|it| (it * 100.0).round() as i64)
}

impl Play {
    fn new(project: &Project, squares: Option<FarSquares>) -> Self {
        let path = project.path().join("test.level");
        std::fs::write(&path, project.level()).unwrap();
        let mut level = RuntimeLevel::prepare(&path, &ClassRegistry::default()).unwrap();
        let mut cells = level.split_for_streaming(&Default::default()).unwrap();
        cells.show_far(squares);
        let mut world = World::new();
        RuntimeLevel::apply_prepared(level, &mut world).unwrap();
        let place = |object: &Value| {
            let at = &object["transform"]["position"];
            let at = [0, 1, 2].map(|i| at[i].as_f64().unwrap());
            (object["id"].as_str().unwrap().to_owned(), at)
        };
        let boxes: Vec<_> = project.objects.iter().map(place).collect();
        let by_place = boxes.iter().enumerate();
        Self {
            world,
            streaming: LevelStreaming::new(cells),
            project: project.path().to_owned(),
            by_place: by_place.map(|(n, (_, at))| (rounded(*at), n)).collect(),
            boxes,
            lists: HashMap::new(),
            now: Vec::new(),
        }
    }

    /// One tick, seen from `x`, as the game does it.
    fn tick(&mut self, x: f64, budget: Duration) {
        self.now = vec![StreamingSource::from([x, 0.0, 0.0])];
        self.streaming.follow_frames(&self.world, Duration::ZERO);
        let settled = self.streaming.is_settled(&self.now);
        if !(self.streaming.follow_far(&self.world) && settled) {
            self.streaming.step(&mut self.world, &self.now, budget);
        }
        publish(&mut self.world);
    }

    fn settle(&mut self, x: f64) {
        for _ in 0..200 {
            self.tick(x, Duration::MAX);
        }
        assert!(self.streaming.is_settled(&self.now) && self.streaming.follow_far(&self.world));
    }

    fn stand_ins(&self) -> Vec<Entity> {
        let all = self.world.query::<&Transform>().map(|(entity, _)| entity);
        all.filter(|it| self.world.stable_id_of(*it).is_none())
            .collect()
    }

    fn is_drawn(&self, entity: Entity) -> bool {
        self.world.get::<NotShown>(entity).is_none()
    }

    /// Of each box, how often it is drawn as itself and in a stand-in.
    fn drawn(&mut self) -> Vec<(usize, usize)> {
        let mut drawn: Vec<(usize, usize)> = self
            .boxes
            .iter()
            .map(|(id, _)| self.world.entity_for(id))
            .map(|it| (usize::from(it.is_some_and(|it| self.is_drawn(it))), 0))
            .collect();
        for entity in self.stand_ins() {
            if !self.is_drawn(entity) {
                continue;
            }
            let corner = self.world.get::<Transform>(entity).unwrap().load().position;
            let asset = pieces_of(&self.world, entity)[0].asset.clone();
            assert!(is_loaded(&asset), "it is not there yet");
            let project = &self.project;
            let places = self.lists.entry(asset).or_insert_with_key(|asset| {
                let list = std::fs::read_to_string(project.join(asset)).unwrap();
                let place = |line: &str| {
                    let parts: Vec<&str> = line.split(' ').collect();
                    [1, 2, 3].map(|i| parts[i].parse().unwrap())
                };
                list.lines().map(place).collect()
            });
            for place in places {
                let at = [0, 1, 2].map(|i| corner[i] + place[i]);
                drawn[self.by_place[&rounded(at)]].1 += 1;
            }
        }
        drawn
    }

    /// How far the box is from `x`.
    fn distance(&self, number: usize, x: f64) -> f64 {
        let at = self.boxes[number].1;
        ((at[0] - x).powi(2) + at[1].powi(2) + at[2].powi(2)).sqrt()
    }

    /// Everything is drawn once: as itself in the load range, and in a stand-in
    /// where its square is further away.
    fn assert_exact(&mut self, x: f64) {
        for (number, drawn) in self.drawn().into_iter().enumerate() {
            let distance = self.distance(number, x);
            assert_eq!(drawn.0 + drawn.1, 1, "{drawn:?} at {distance} m from {x}");
            // A square of 128 m that is just within 1.15 times the range.
            assert!(
                distance >= 256.0 || drawn.0 == 1,
                "a stand-in at {distance} m"
            );
            assert!(
                distance <= 256.0 * 1.15 + 182.0 || drawn.1 == 1,
                "itself at {distance} m"
            );
        }
    }
}

#[test]
fn everything_is_drawn_once_wherever_one_goes() {
    let project = Project::new(45);
    let mut play = Play::new(&project, Some(project.bake().squares));
    for step in -6..6 {
        let x = f64::from(step) * 317.0;
        play.settle(x);
        play.assert_exact(x);
    }
    let (shown, there) = play.streaming.far_squares();
    assert!(shown > 20 && there < 3 * shown, "{shown} of {there}");
    play.streaming.end_far(&mut play.world);
    assert_eq!(play.stand_ins(), []);
}

#[test]
fn a_level_without_squares_plays_as_before() {
    let project = Project::new(20);
    let made = project.bake().squares;
    let mut other = made.clone();
    other.from = 300.0;
    let mut plain = Play::new(&project, None);
    let mut foreign = Play::new(&project, Some(other));
    for x in [-900.0, 0.0, 700.0] {
        plain.settle(x);
        foreign.settle(x);
        assert_eq!(plain.drawn(), foreign.drawn());
        assert_eq!(plain.stand_ins(), []);
        let drawn = plain.drawn();
        let near = (0..drawn.len()).filter(|n| plain.distance(*n, x) < 256.0);
        assert!(near.into_iter().all(|n| drawn[n] == (1, 0)));
        assert!(drawn.contains(&(0, 0)));
    }
}

/// Assets that load late and in any order, and one part of a cell in a tick.
#[test]
fn nothing_goes_missing_while_things_load() {
    let project = Project::new(45);
    let mut play = Play::new(&project, Some(project.bake().squares));
    play.settle(-1500.0);
    let mut loaded: HashSet<String> = play.assets().into_iter().collect();
    let mut seed = 7_u64;
    let mut random = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        seed >> 33
    };
    let there = (-750..750).map(|step| f64::from(step) * 2.0);
    for x in there.clone().chain(there.rev()) {
        loaded.extend(play.assets().into_iter().filter(|_| random() % 300 == 0));
        LOADED.set(Some(loaded.clone()));
        play.tick(x, Duration::ZERO);
        for (number, drawn) in play.drawn().into_iter().enumerate() {
            assert_eq!(drawn.0 + drawn.1, 1, "box {number} from {x}: {drawn:?}");
        }
        // What left the world is loaded again when it comes back.
        let now: HashSet<String> = play.assets().into_iter().collect();
        loaded.retain(|it| now.contains(it) || it == "box");
    }
    LOADED.set(None);
    play.settle(0.0);
    play.assert_exact(0.0);
}

impl Play {
    /// What everything in the world shows.
    fn assets(&self) -> Vec<String> {
        let all = self.world.query::<&StreamingPiece>();
        all.map(|(_, piece)| piece.asset.clone()).collect()
    }
}

#[test]
fn a_stand_in_that_cannot_be_loaded_gives_way_to_those_below_it() {
    let project = Project::new(45);
    let mut made = project.bake().squares;
    let one = made.squares.iter_mut().find(|it| it.size == 2).unwrap();
    one.asset = Some("lost.mesh".to_owned());
    made.squares.retain(|it| it.size != 3 || it.place[0] != 1);
    let mut play = Play::new(&project, Some(made));
    for x in [-1900.0, 0.0, 1900.0, 0.0] {
        play.settle(x);
        play.assert_exact(x);
    }
}

#[test]
fn a_stand_in_is_no_object_of_the_level() {
    let project = Project::new(20);
    let mut play = Play::new(&project, Some(project.bake().squares));
    play.settle(0.0);
    let there = play.stand_ins();
    assert!(there.len() > 10);
    let listed = play.world.descendants_of(None);
    assert!(there.iter().all(|it| !listed.contains(it)));
    let known: HashSet<&str> = play.boxes.iter().map(|(id, _)| id.as_str()).collect();
    assert!(ids(&play.world)
        .iter()
        .all(|id| known.contains(id.as_str())));
}

#[test]
fn far_from_the_origin_everything_is_where_it_was() {
    let mut project = Project::new(20);
    for object in &mut project.objects {
        let x = object["transform"]["position"][0].as_f64().unwrap();
        object["transform"]["position"][0] = json!(x + 100_000.0);
    }
    let mut play = Play::new(&project, Some(project.bake().squares));
    // `Play::drawn` finds each box by its place, to a centimetre.
    play.settle(100_300.0);
    play.assert_exact(100_300.0);
}
