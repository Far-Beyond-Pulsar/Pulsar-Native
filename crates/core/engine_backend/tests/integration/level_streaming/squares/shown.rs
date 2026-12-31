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
                let (asset, gone) = asset.split_once('#').unwrap_or((asset, ""));
                let gone: Vec<usize> = gone.split(',').filter_map(|it| it.parse().ok()).collect();
                let read = |file: &str| std::fs::read_to_string(project.join(file)).unwrap();
                let list = read(asset);
                let owners = read(&asset.replace(".mesh", ".owners"));
                let place = |line: &str| {
                    let parts: Vec<&str> = line.split(' ').collect();
                    [1, 2, 3].map(|i| parts[i].parse().unwrap())
                };
                let lines = list.lines().zip(owners.lines());
                let left = lines.filter(|(_, of)| !gone.contains(&of.parse().unwrap()));
                left.map(|(line, _)| place(line)).collect()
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

impl Play {
    fn number(&self, id: &str) -> usize {
        self.boxes.iter().position(|(it, _)| it == id).unwrap()
    }

    fn move_away(&mut self, id: &str) {
        let entity = self.world.entity_for(id).unwrap();
        let mut at = self.world.get::<Transform>(entity).unwrap().load();
        at.position[1] += 3.0;
        self.world.insert(entity, Transform::new(at));
    }

    /// Wait for the workers, which are told nothing of ticks.
    fn settle_with_workers(&mut self, x: f64) {
        let started = std::time::Instant::now();
        loop {
            self.tick(x, Duration::MAX);
            if self.streaming.is_settled(&self.now) && self.streaming.follow_far(&self.world) {
                publish(&mut self.world);
                break;
            }
            assert!(started.elapsed().as_secs() < 60, "it does not come to rest");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// What play destroyed or moved is in no stand-in, of any size, from the moment
/// it is out of the load range. All else is still drawn once.
#[test]
fn what_play_destroyed_or_moved_is_not_seen_at_its_place_from_far_away() {
    let project = Project::new(45);
    let mut play = Play::new(&project, Some(project.bake().squares));
    play.streaming.let_changed_leave();
    play.settle_with_workers(0.0);
    let near: Vec<String> = (0..play.boxes.len())
        .filter(|number| play.distance(*number, 0.0) < 150.0)
        .map(|number| play.boxes[number].0.clone())
        .collect();
    assert!(near.len() > 6);
    let (destroyed, moved) = (near[..3].to_vec(), near[3..6].to_vec());
    for id in &destroyed {
        let entity = play.world.entity_for(id).unwrap();
        play.world.despawn_tree(entity);
    }
    for id in &moved {
        play.move_away(id);
    }
    // Far away from the start, and never here.
    let lost = play.boxes[0].0.clone();
    play.streaming.destroy(&play.world, &lost);
    let gone: HashSet<usize> = destroyed
        .iter()
        .chain(&moved)
        .chain([&lost])
        .map(|id| play.number(id))
        .collect();
    let there = (0..60).map(|step| f64::from(step) * 25.0);
    for x in there {
        play.settle_with_workers(x);
        for (number, drawn) in play.drawn().into_iter().enumerate() {
            if gone.contains(&number) {
                assert_eq!(drawn.1, 0, "box {number} in a stand-in, from {x}");
            } else {
                assert_eq!(drawn.0 + drawn.1, 1, "box {number} from {x}: {drawn:?}");
            }
        }
    }
    assert!(moved.iter().all(|id| play.world.entity_for(id).is_none()));

    // Back again they are as play left them.
    play.settle_with_workers(0.0);
    assert!(destroyed
        .iter()
        .all(|id| play.world.entity_for(id).is_none()));
    assert!(moved.iter().all(|id| play.world.entity_for(id).is_some()));
}

/// While the level plays on, not only once all is at rest.
#[test]
fn nothing_goes_missing_while_a_stand_in_is_made_again() {
    let project = Project::new(45);
    let mut play = Play::new(&project, Some(project.bake().squares));
    play.settle_with_workers(-1900.0);
    let mut gone = HashSet::new();
    for step in 0..400 {
        if step % 20 == 0 {
            let number = step * 5 + 3;
            let id = play.boxes[number].0.clone();
            if play.world.entity_for(&id).is_none() {
                play.streaming.destroy(&play.world, &id);
                gone.insert(number);
            }
        }
        play.tick(-1900.0 + step as f64, Duration::ZERO);
        for (number, drawn) in play.drawn().into_iter().enumerate() {
            let all = drawn.0 + drawn.1;
            let is_gone = gone.contains(&number);
            assert!(all == 1 || is_gone && all == 0, "box {number}: {drawn:?}");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(gone.len() > 10);
    play.settle_with_workers(-1500.0);
    let drawn = play.drawn();
    assert!(gone.iter().all(|number| drawn[*number] == (0, 0)));
}

#[test]
fn what_is_under_something_destroyed_goes_with_it() {
    let mut project = Project::new(12);
    project.objects[0]["transform"]["rotation"] = json!([0.0, 0.0, 0.0]);
    let mut under = piece("under", [30.0, 0.0, 0.0], "box", 2.0);
    under["parent"] = json!("box0");
    project.objects.push(under);
    let made = project.bake().squares;
    assert_eq!(made.parents.get("under").map(String::as_str), Some("box0"));
    let shows_it = |play: &Play| {
        let shown = play.stand_ins().into_iter();
        let shown = shown.filter(|it| play.is_drawn(*it));
        let mut assets = shown.map(|it| pieces_of(&play.world, it)[0].asset.clone());
        assets.all(|asset| !asset.contains('#'))
    };
    let mut play = Play::new(&project, Some(made));
    // It is found by its place in the world.
    let at = play.boxes[0].1;
    let last = play.boxes.len() - 1;
    play.boxes[last].1 = [at[0] + 30.0, at[1], at[2]];
    play.by_place.insert(rounded(play.boxes[last].1), last);
    play.settle_with_workers(1500.0);
    assert!(shows_it(&play));
    play.assert_exact(1500.0);
    let destroyed = play.boxes[0].0.clone();
    play.streaming.destroy(&play.world, &destroyed);
    play.settle_with_workers(1500.0);
    let drawn = play.drawn();
    assert_eq!((drawn[0], drawn[last]), ((0, 0), (0, 0)));
    assert_eq!(drawn.iter().filter(|it| it.1 + it.0 == 1).count(), last - 1);
}

/// A game played in the project makes what is missing as it goes.
#[test]
fn play_makes_what_is_missing_and_shows_it_once_it_is_there() {
    let project = Project::new(45);
    let path = project.path().join("test.level");
    std::fs::write(&path, project.level()).unwrap();
    let mut level = RuntimeLevel::prepare(&path, &ClassRegistry::default()).unwrap();
    let mut cells = level.split_for_streaming(&Default::default()).unwrap();
    let (squares, missing) = find_level(&level, &cells, project.path()).unwrap();
    assert!(squares.squares.iter().all(|it| it.is_missing));
    let mut play = Play::new(&project, None);
    cells.show_far(Some(squares));
    cells.make_far(Some(missing.expect("there is something to make")));
    play.streaming = LevelStreaming::new(cells);
    let started = std::time::Instant::now();
    while play.stand_ins().is_empty() {
        play.tick(0.0, Duration::MAX);
        let drawn = play.drawn();
        let near = (0..drawn.len()).filter(|it| play.distance(*it, 0.0) < 256.0);
        let is_early = play.world.entity_for(&play.boxes[1012].0).is_none();
        assert!(is_early || near.into_iter().all(|it| drawn[it].0 + drawn[it].1 == 1));
        assert!(started.elapsed().as_secs() < 120);
        std::thread::sleep(Duration::from_millis(5));
    }
    play.settle_with_workers(0.0);
    play.assert_exact(0.0);
    assert_eq!(project.bake().baked, 0);
}
