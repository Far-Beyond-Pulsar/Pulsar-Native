//! Making the stand-ins of far places: which are made, and when again.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use engine_backend::scene::level_streaming::squares::bake::{
    bake_level, find_level, BakeReport, BakedSquare, FarParts, FarPartsRegistration, SquareBaker,
    SquareBakerRegistration, SquareCutterRegistration, SquareJob,
};
use engine_backend::scene::level_streaming::squares::{FarSquare, FarSquares};
use pulsar_class::ClassRegistry;
use pulsar_scene_model::ComponentInstance;

use super::*;

mod shown;

/// Something a stand-in shows. `asset` says in the project what it looks like.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingPiece {
    #[property]
    pub asset: String,
    #[property]
    pub radius: f32,
}

#[register_world_component]
impl StreamingPiece {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingPiece",
        reach: |value| Some(value.downcast_ref::<StreamingPiece>()?.radius),
        in_metres: false,
        reach_assets: None,
        scenery: false,
        as_loaded: None,
    }
}

pulsar_plugins::inventory::submit! {
    SquareBakerRegistration {
        origin: "engine:level_streaming_test",
        name: "test.squares",
        version: 1,
        quality: || json!({ "error": 1.0 }),
        open: |project| Box::new(Lister(project.to_owned())),
    }
}

pulsar_plugins::inventory::submit! {
    SquareCutterRegistration {
        origin: "engine:level_streaming_test",
        name: "test.squares",
        without: |asset, owners, gone| {
            let numbers = gone.iter().map(|it| it.to_string()).collect::<Vec<_>>().join(",");
            assert!(!gone.is_empty() && owners.ends_with("list.owners"));
            let radius = 1.0;
            let asset = format!("{asset}#{numbers}");
            Ok(Some(Box::new(StreamingPiece { asset, radius })))
        },
    }
}

/// Its stand-ins are lists of what is in them and where, in metres, and of the
/// number of the object that each line is of. It cannot make those with something
/// that looks `broken`.
struct Lister(PathBuf);

fn asset_of(component: &ComponentInstance) -> Option<&str> {
    let is_piece = component.class_name == "StreamingPiece";
    component.data["asset"].as_str().filter(|_| is_piece)
}

impl SquareBaker for Lister {
    fn assets(&self, component: &ComponentInstance) -> Option<Vec<PathBuf>> {
        Some(vec![self.0.join(asset_of(component)?)])
    }

    fn bake(&self, job: &SquareJob) -> Result<BakedSquare, String> {
        let mut lines = Vec::new();
        let mut owners = Vec::new();
        for (number, object) in job.objects.iter().enumerate() {
            for (part, component) in object.components.iter().copied() {
                let looks = std::fs::read_to_string(self.0.join(asset_of(component).unwrap()));
                let at = (object.at * *part).w_axis.truncate();
                std::fs::write(job.folder.join("half"), "").unwrap();
                match looks.unwrap().as_str() {
                    "broken" => return Err("it is broken".into()),
                    looks => lines.push(format!("{looks} {} {} {}", at.x, at.y, at.z)),
                }
                owners.push(number.to_string());
            }
        }
        for below in &job.below {
            let of = std::fs::read_to_string(below.owners.as_ref().unwrap()).unwrap();
            let of = of.lines().map(|it| it.parse::<u32>().unwrap());
            owners.extend(of.map(|it| (it + below.first).to_string()));
            let (mesh, at) = (&below.asset, below.at);
            for line in std::fs::read_to_string(mesh).unwrap().lines() {
                let mut parts = line.split(' ');
                let looks = parts.next().unwrap();
                let place: Vec<f64> = parts.map(|it| it.parse().unwrap()).collect();
                let place = at.transform_point3(glam::DVec3::from_slice(&place));
                lines.push(format!("{looks} {} {} {}", place.x, place.y, place.z));
            }
        }
        std::fs::remove_file(job.folder.join("half")).ok();
        std::fs::write(job.folder.join("list.mesh"), lines.join("\n")).unwrap();
        std::fs::write(job.folder.join("list.owners"), owners.join("\n")).unwrap();
        Ok(BakedSquare {
            asset: Some("list.mesh".into()),
            owners: Some("list.owners".into()),
            problems: Vec::new(),
        })
    }
}

/// A project with a level of its own.
struct Project {
    folder: tempfile::TempDir,
    objects: Vec<Value>,
    settings: Value,
}

fn piece(id: &str, at: [f64; 3], asset: &str, radius: f32) -> Value {
    let mut object = object(
        id,
        0.0,
        None,
        json!([{"class_name": "StreamingPiece", "data": {"asset": asset, "radius": radius}}]),
    );
    object["transform"]["position"] = json!(at);
    object
}

impl Project {
    /// `side` by `side` boxes over 4 km.
    fn new(side: usize) -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("box"), "box").unwrap();
        std::fs::write(folder.path().join("ball"), "ball").unwrap();
        let apart = 4000.0 / side as f64;
        let at = |n: usize| (n as f64 + 0.5) * apart - 2000.0;
        let boxes = (0..side * side).map(|n| {
            let place = [at(n % side), 1.0, at(n / side)];
            piece(&format!("box{n}"), place, "box", 2.0)
        });
        Self {
            objects: boxes.collect(),
            folder,
            settings: json!({
                "level_streaming": true, "streaming_cell_size": 64.0, "streaming_load_range": 256.0,
            }),
        }
    }

    fn path(&self) -> &Path {
        self.folder.path()
    }

    fn level(&self) -> Vec<u8> {
        let level = json!({
            "version": "2.3", "objects": self.objects, "components": {}, "metadata": {},
            "world_settings": self.settings,
        });
        level.to_string().into_bytes()
    }

    fn bake(&self) -> BakeReport {
        self.bake_until(&|| false).unwrap().expect("it has squares")
    }

    fn bake_until(
        &self,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<BakeReport>, String> {
        bake_level(
            &self.level(),
            &ClassRegistry::default(),
            self.path(),
            cancelled,
        )
    }

    /// What a game that is played in the project finds.
    fn find(&self) -> Option<FarSquares> {
        let path = self.path().join("test.level");
        std::fs::write(&path, self.level()).unwrap();
        let mut level = RuntimeLevel::prepare(&path, &ClassRegistry::default()).unwrap();
        let cells = level.split_for_streaming(&Default::default()).unwrap();
        let (mut squares, _) = find_level(&level, &cells, self.path())?;
        squares.squares.retain(|it| !it.is_missing);
        (!squares.squares.is_empty()).then_some(squares)
    }

    /// What `square` shows, in the level's axes.
    fn shows(&self, squares: &FarSquares, square: &FarSquare) -> Vec<(String, [f64; 3])> {
        let side = squares.side * f64::from(square.size).exp2();
        let list = std::fs::read_to_string(self.path().join(square.asset.as_ref().unwrap()));
        let read = |line: &str| {
            let parts: Vec<&str> = line.split(' ').collect();
            let place = [0, 1, 2]
                .map(|i| parts[i + 1].parse::<f64>().unwrap() + square.place[i] as f64 * side);
            (parts[0].to_owned(), place)
        };
        list.unwrap().lines().map(read).collect()
    }

    /// The folders of stand-ins, and whether something half made is in one.
    fn folders(&self) -> (usize, bool) {
        let all = self.path().join(".pulsar/cache/derived/squares");
        let folders = std::fs::read_dir(all).unwrap().map(|it| it.unwrap().path());
        let folders: Vec<_> = folders.filter(|it| it.is_dir()).collect();
        let half = |it: &PathBuf| it.join("half").exists() || !it.join("square.json").exists();
        (folders.len(), folders.iter().any(half))
    }
}

/// A class that no stand-in shows, but for what stands for it: a box on each side.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct StreamingPair {
    #[property]
    pub apart: f32,
}

#[register_world_component]
impl StreamingPair {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingPair",
        reach: |value| Some(value.downcast_ref::<StreamingPair>()?.apart),
        in_metres: false,
        reach_assets: None,
        scenery: false,
        as_loaded: None,
    }
}

pulsar_plugins::inventory::submit! {
    FarPartsRegistration {
        origin: "engine:level_streaming_test",
        class_name: "StreamingPair",
        version: 1,
        parts: |project, component| {
            let apart = component.data["apart"].as_f64()?;
            let part = |x: f64| (
                glam::DMat4::from_translation(glam::DVec3::new(x, 0.0, 0.0)),
                ComponentInstance {
                    class_name: "StreamingPiece".into(),
                    enabled: true,
                    data: json!({ "asset": "ball", "radius": 1.0 }),
                },
            );
            Some(FarParts {
                parts: vec![part(-apart), part(apart)],
                files: vec![project.join("pair")],
            })
        },
    }
}

#[test]
fn a_plugin_says_what_stands_for_its_own_objects() {
    let mut project = Project::new(4);
    std::fs::write(project.path().join("pair"), "one").unwrap();
    let pair = json!([{"class_name": "StreamingPair", "data": {"apart": 2.0}}]);
    let mut pair = object("pair", 0.0, None, pair);
    pair["transform"]["position"] = json!([60.0, 0.0, 60.0]);
    pair["transform"]["rotation"] = json!([0.0, 90.0, 0.0]);
    project.objects.push(pair);
    let made = project.bake().squares;
    assert_eq!(made.classes, ["StreamingPair", "StreamingPiece"]);
    let of_pair = |it: &&FarSquare| it.objects.contains(&"pair".to_owned());
    let square = made.squares.iter().find(of_pair).unwrap();
    let mut balls = project.shows(&made, square);
    balls.retain(|(looks, _)| looks == "ball");
    let mut places: Vec<[i64; 3]> = balls
        .iter()
        .map(|(_, at)| at.map(|it| it.round() as i64))
        .collect();
    places.sort_unstable();
    assert_eq!(places, [[60, 0, 58], [60, 0, 62]], "they turn with it");

    // A file of theirs is part of what the square is made of.
    std::fs::write(project.path().join("pair"), "another").unwrap();
    assert!(project.bake().baked > 0);
}

/// The squares whose stand-in is another one.
fn changed(before: &FarSquares, after: &FarSquares) -> Vec<(i8, [i64; 3])> {
    let before: BTreeSet<_> = before.squares.iter().map(key).collect();
    let new = after.squares.iter().filter(|it| !before.contains(&key(it)));
    new.map(|it| (it.size, it.place)).collect()
}

fn key(square: &FarSquare) -> (i8, [i64; 3], &Option<String>) {
    (square.size, square.place, &square.asset)
}

#[test]
fn every_square_is_made_once_and_only_those_with_a_change_again() {
    let mut project = Project::new(45);
    let first = project.bake();
    assert_eq!((first.squares.side, first.squares.from), (128.0, 256.0));
    assert_eq!(first.baked, first.squares.squares.len());
    assert_eq!((first.kept, first.warnings.len()), (0, 0));

    let second = project.bake();
    assert_eq!((second.baked, second.kept), (0, first.baked));
    assert_eq!(second.squares, first.squares);

    project.objects[1000]["transform"]["position"][1] = json!(3.0);
    let moved = project.bake();
    let again = changed(&first.squares, &moved.squares);
    let sizes: Vec<i8> = again.iter().map(|(size, _)| *size).collect();
    let top = first.squares.squares.iter().map(|it| it.size).max();
    assert_eq!(sizes, (0..=top.unwrap()).collect::<Vec<_>>());
    assert_eq!(moved.baked, sizes.len());
    for pair in again.windows(2) {
        assert_eq!(
            pair[0].1.map(|it| it >> 1),
            pair[1].1,
            "one above the other"
        );
    }

    // The file that all of them show.
    std::fs::write(project.path().join("box"), "crate").unwrap();
    assert_eq!(project.bake().kept, 0);
}

#[test]
fn a_square_shows_what_is_in_it_and_nothing_else() {
    let mut project = Project::new(12);
    // It is seen from further away than the boxes: in no small square.
    project
        .objects
        .push(piece("hall", [900.0, 0.0, 900.0], "ball", 200.0));
    // Nothing of these is shown.
    let mut hidden = piece("hidden", [0.0; 3], "ball", 1.0);
    hidden["visible"] = json!(false);
    project.objects.push(hidden);
    project.objects.push(object("other", 0.0, None, block(1.0)));
    let made = project.bake().squares;
    let sizes: BTreeSet<i8> = made.squares.iter().map(|it| it.size).collect();
    let mut halls = BTreeSet::new();
    for size in sizes {
        let mut boxes = 0;
        for square in made.squares.iter().filter(|it| it.size == size) {
            for (looks, at) in project.shows(&made, square) {
                if looks == "ball" {
                    assert_eq!(at, [900.0, 0.0, 900.0]);
                    halls.insert(size);
                } else {
                    let side = made.side * f64::from(size).exp2();
                    assert_eq!(at.map(|it| (it / side).floor() as i64), square.place);
                    boxes += 1;
                }
            }
        }
        assert_eq!(boxes, 144, "size {size}");
    }
    // 693 m from corner to corner of its bounds: a cell of 1024 m.
    assert_eq!(halls.first(), Some(&4));
}

#[test]
fn a_cancelled_run_leaves_only_whole_squares_and_the_next_goes_on() {
    let project = Project::new(20);
    let asked = AtomicUsize::new(0);
    let stopped = project.bake_until(&|| asked.fetch_add(1, Ordering::Relaxed) >= 50);
    assert!(stopped.is_err());
    let (there, is_half) = project.folders();
    assert!((1..=50).contains(&there) && !is_half, "{there}");
    let rest = project.bake();
    assert!(rest.kept > 0 && rest.kept + rest.baked == rest.squares.squares.len());
}

#[test]
fn a_square_that_cannot_be_made_does_not_stop_the_rest() {
    let mut project = Project::new(20);
    std::fs::write(project.path().join("bad"), "broken").unwrap();
    project.objects[210] = piece("box210", [100.0, 1.0, 100.0], "bad", 2.0);
    let made = project.bake();
    assert_eq!(made.warnings.len(), 1, "{:?}", made.warnings);
    assert!(made.warnings[0].contains("128 m from [0.0, 0.0, 0.0]"));
    assert!(!project.folders().1);
    let is_it = |square: &FarSquare| square.size == 0 && square.place == [0; 3];
    assert!(!made.squares.squares.iter().any(is_it));
    let larger = made.squares.squares.iter().filter(|it| it.size == 5);
    let shown: usize = larger
        .map(|it| project.shows(&made.squares, it).len())
        .sum();
    assert_eq!(shown, 399);

    // Once it can be made, all above it are made again.
    std::fs::write(project.path().join("bad"), "box").unwrap();
    let repaired = project.bake();
    assert!(repaired.warnings.is_empty());
    assert!(repaired.squares.squares.iter().any(is_it));
}

#[test]
fn play_in_the_project_takes_what_is_made_and_as_the_level_is() {
    let mut project = Project::new(12);
    assert_eq!(project.find(), None, "nothing was made");
    let made = project.bake().squares;
    assert_eq!(project.find().as_ref(), Some(&made));
    project.objects[60]["transform"]["position"][1] = json!(3.0);
    let left = project.find().unwrap();
    assert!(left.squares.len() < made.squares.len());
    assert_eq!(changed(&made, &left), [], "none is made on the way");
    // A stand-in with a file that is gone counts as not there.
    let gone = left.squares[0].asset.as_ref().unwrap();
    std::fs::remove_file(project.path().join(gone)).unwrap();
    assert!(project.find().unwrap().squares.len() < left.squares.len());
}

#[test]
fn a_level_says_whether_it_has_squares() {
    let mut project = Project::new(4);
    project.settings["streaming_far_squares"] = json!(false);
    assert!(project.bake_until(&|| false).unwrap().is_none());
    project.settings["streaming_far_squares"] = json!(true);
    assert!(project.bake_until(&|| false).unwrap().is_some());
    project.settings["level_streaming"] = json!(false);
    assert!(project.bake_until(&|| false).unwrap().is_none());
}
