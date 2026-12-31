//! What play changed, where files say how far it goes.

use super::*;
use std::sync::Condvar;
use std::thread::ThreadId;

/// Stands in for the files of the meshes: who read which, and those that take
/// long to read.
struct Files {
    read: Vec<(String, ThreadId)>,
    slow: Vec<String>,
}

static FILES: Mutex<Files> = Mutex::new(Files {
    read: Vec::new(),
    slow: Vec::new(),
});
/// Who asked the disk about which: what `engine_fs::read_ahead` remembers is
/// not asked again.
static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Something in [`FILES`] changed.
static CHANGED: Condvar = Condvar::new();

/// Wait until `done`. The time is so long that something is wrong after it.
fn wait_until(done: impl Fn(&Files) -> bool) {
    let files = FILES.lock().unwrap();
    let long = Duration::from_secs(20);
    let waited = CHANGED.wait_timeout_while(files, long, |files| !done(files));
    assert!(!waited.unwrap().1.timed_out());
}

/// How far the mesh in `asset` goes; its name may begin with another answer.
pub(super) fn read(asset: &str) -> Option<f32> {
    let file = std::path::Path::new(asset);
    engine_fs::read_ahead::remembered("test.asked", file, || {
        ASKED.lock().unwrap().push(asset.to_owned());
        Some(())
    });
    let reader = std::thread::current().id();
    FILES.lock().unwrap().read.push((asset.to_owned(), reader));
    CHANGED.notify_all();
    wait_until(|files| !files.slow.iter().any(|slow| slow == asset));
    match asset.split(' ').next() {
        Some("unknown") => None,
        Some("huge") => Some(1000.0),
        Some("broken") => panic!("a class that cannot read its file"),
        _ => Some(0.1),
    }
}

/// While it is there, who reads this asset waits.
struct Slow(String);

impl Slow {
    fn new(asset: &str) -> Self {
        FILES.lock().unwrap().slow.push(asset.to_owned());
        Self(asset.to_owned())
    }
}

impl Drop for Slow {
    fn drop(&mut self) {
        FILES.lock().unwrap().slow.retain(|asset| *asset != self.0);
        CHANGED.notify_all();
    }
}

/// How often `asset` was read, by the level's split too.
fn reads(asset: &str) -> usize {
    let files = FILES.lock().unwrap();
    files.read.iter().filter(|(read, _)| read == asset).count()
}

/// How often `asset` was read since the `planned` first times: never by a tick,
/// which is this thread.
fn reads_since(asset: &str, planned: usize) -> usize {
    let files = FILES.lock().unwrap();
    let of = files.read.iter().filter(|(read, _)| read == asset);
    let since: Vec<_> = of.skip(planned).collect();
    let tick = std::thread::current().id();
    assert!(since.iter().all(|(_, it)| *it != tick), "a tick read it");
    since.len()
}

/// A component that says how far it goes in `asset`.
fn mesh(asset: &str) -> Value {
    json!([{"class_name": "StreamingMesh", "data": {"asset": asset, "skeleton": "", "shade": 0.0}}])
}

fn write(world: &mut World, id: &str, write: impl FnOnce(&mut StreamingMesh)) {
    let instance = attachments::instances(world, world.entity_for(id).unwrap())[0];
    write(&mut world.get_mut::<StreamingMesh>(instance).unwrap());
}

/// [`camp_where`] what play changed may leave.
fn camp(load: Load, asset: &str) -> (World, LevelStreaming) {
    camp_where(true, load, asset)
}

/// A tent with the mesh `asset` in the layer `quest`, and a mate beside it.
fn camp_where(changed_leaves: bool, load: Load, asset: &str) -> (World, LevelStreaming) {
    let (mut world, cells) = load(vec![
        in_layer(object("tent", 0.0, None, mesh(asset)), "quest"),
        in_layer(object("mate", 1.0, None, block(1.0)), "quest"),
    ]);
    let cells = cells.unwrap();
    layers::begin(&world, cells.layers(), &json!({}), Default::default());
    let mut streaming = LevelStreaming::new(cells);
    if changed_leaves {
        streaming.let_changed_leave();
    }
    go(&mut streaming, &mut world, 0.0);
    (world, streaming)
}

/// Look again from far away until nothing waits any more.
fn until_nothing_waits(streaming: &mut LevelStreaming, world: &mut World) {
    let started = std::time::Instant::now();
    loop {
        wait_for_a_look(streaming, world);
        if streaming.is_settled(&[[5000.0, 0.0, 0.0]]) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "it waits on");
        std::thread::yield_now();
        go(streaming, world, 5000.0);
    }
}

fn height(world: &World, id: &str) -> f64 {
    let object = world.entity_for(id).unwrap();
    world.get::<Transform>(object).unwrap().load().position[1]
}

/// Every way a level's cells wait, with an asset of its own.
fn each_way(name: &str, test: impl Fn(Load, &str)) {
    for (way, load) in WAYS.into_iter().enumerate() {
        test(load, &format!("{name} {way}.mesh"));
    }
}

/// On Windows each question takes tens of microseconds, and a large level shows
/// the same few meshes on every one of its objects.
#[test]
fn a_split_asks_the_disk_once_about_a_file_many_objects_show() {
    let asset = "shown by many.mesh";
    let tents = (0..20).map(|n| object(&format!("tent{n}"), f64::from(n), None, mesh(asset)));
    let (_, cells) = load(tents.collect());
    assert!(cells.is_some());
    assert!(reads(asset) >= 20);
    let asked = ASKED.lock().unwrap();
    assert_eq!(asked.iter().filter(|it| *it == asset).count(), 1);
}

/// The level's split has read it already.
#[test]
fn what_was_only_moved_leaves_at_once_and_no_file_is_read() {
    each_way("moved", |load, asset| {
        let (mut world, mut streaming) = camp(load, asset);
        let planned = reads(asset);
        assert!(planned > 0, "the split reads it");
        for to in [0.5, 1.0] {
            lift(&mut world, "tent", to);
            // As a system does that writes what is there already.
            write(&mut world, "tent", |mesh| mesh.asset = asset.to_owned());
            go(&mut streaming, &mut world, 5000.0);
            assert_eq!(ids(&world), [""; 0]);
            go(&mut streaming, &mut world, 0.0);
            assert_eq!(height(&world, "tent"), to);
        }
        assert_eq!(reads_since(asset, planned), 0);
    });
}

#[test]
fn another_mesh_is_measured_in_the_background() {
    each_way("other", |load, asset| {
        let (mut world, mut streaming) = camp(load, "small.mesh");
        write(&mut world, "tent", |mesh| mesh.asset = asset.to_owned());
        let slow = Slow::new(asset);
        go(&mut streaming, &mut world, 5000.0);
        wait_until(|files| files.read.iter().any(|(read, _)| read == asset));
        for _ in 0..3 {
            assert_eq!(ids(&world), ["tent"], "not known yet");
            let far = [[5000.0, 0.0, 0.0]];
            assert!(streaming.is_settled(&far), "it waits, and that is no work");
            wait_for_a_look(&mut streaming, &world);
            go(&mut streaming, &mut world, 5000.0);
        }
        drop(slow);
        until_nothing_waits(&mut streaming, &mut world);
        assert!(streaming.is_streamed_out("tent"));

        // What was measured goes with it.
        go(&mut streaming, &mut world, 0.0);
        write(&mut world, "tent", |mesh| assert_eq!(mesh.asset, asset));
        lift(&mut world, "tent", 0.5);
        go(&mut streaming, &mut world, 5000.0);
        assert!(ids(&world).is_empty());
        assert_eq!(reads_since(asset, 0), 1);
    });
}

/// What was measured is not what it is any more, so it is measured anew.
#[test]
fn what_changes_before_every_look_stays_until_it_rests() {
    each_way("busy", |load, asset| {
        let (mut world, mut streaming) = camp(load, asset);
        let planned = reads(asset);
        for turn in 0..4 {
            write(&mut world, "tent", |mesh| mesh.shade += 1.0);
            go(&mut streaming, &mut world, 5000.0);
            wait_until(|files| {
                let of = files.read.iter().filter(|(read, _)| read == asset);
                of.count() > planned + turn
            });
            assert_eq!(ids(&world), ["tent"]);
            wait_for_a_look(&mut streaming, &world);
        }
        until_nothing_waits(&mut streaming, &mut world);
        assert!(ids(&world).is_empty());
        reads_since(asset, planned);
        go(&mut streaming, &mut world, 0.0);
        write(&mut world, "tent", |mesh| assert_eq!(mesh.shade, 4.0));
    });
}

/// It is not known how far it goes, it goes too far, or its class panics.
#[test]
fn what_files_do_not_let_leave_stays() {
    for says in ["unknown", "huge", "broken"] {
        each_way(says, |load, asset| {
            let (mut world, mut streaming) = camp(load, "small.mesh");
            write(&mut world, "tent", |mesh| mesh.asset = asset.to_owned());
            go(&mut streaming, &mut world, 5000.0);
            until_nothing_waits(&mut streaming, &mut world);
            assert_eq!(ids(&world), ["tent"], "{asset}");
            assert_eq!(reads_since(asset, 0), 1);
        });
    }
}

/// Near again before it is known how far it goes, it is in like all the others:
/// the same object, once.
#[test]
fn what_waits_for_files_is_there_when_its_cell_comes_back() {
    each_way("back", |load, asset| {
        let (mut world, mut streaming) = camp(load, "small.mesh");
        write(&mut world, "tent", |mesh| mesh.asset = asset.to_owned());
        let tent = world.entity_for("tent");
        let slow = Slow::new(asset);
        go(&mut streaming, &mut world, 5000.0);
        go(&mut streaming, &mut world, 0.0);
        assert_eq!(ids(&world), ["mate", "tent"]);
        assert_eq!(world.entity_for("tent"), tent);
        wait_for_a_look(&mut streaming, &world);
        assert!(streaming.is_settled(&[[0.0; 3]]), "it does not wait");
        drop(slow);
        go(&mut streaming, &mut world, 5000.0);
        until_nothing_waits(&mut streaming, &mut world);
        assert!(ids(&world).is_empty());
    });
}

/// A layer that is turned off takes out what is in it without asking how far it
/// goes. That is asked when it is to leave by distance.
#[test]
fn a_layer_that_is_off_waits_for_no_file() {
    for (says, stays) in [("small layer", false), ("huge layer", true)] {
        each_way(says, |load, asset| {
            let (mut world, mut streaming) = camp(load, "small.mesh");
            write(&mut world, "tent", |mesh| mesh.asset = asset.to_owned());
            for gives_way in [false, true] {
                layers::set_on(&world, "quest", false);
                if gives_way {
                    streaming.give_way(&mut world, "tent");
                    assert!(!has(&world, "tent"), "at once");
                }
                go(&mut streaming, &mut world, 0.0);
                assert!(ids(&world).is_empty(), "off");
                assert!(layers::is_ready(&world, "quest"));
                layers::set_on(&world, "quest", true);
                go(&mut streaming, &mut world, 0.0);
                assert_eq!(ids(&world), ["mate", "tent"], "on");
            }
            assert_eq!(reads(asset), 0);
            go(&mut streaming, &mut world, 5000.0);
            until_nothing_waits(&mut streaming, &mut world);
            assert_eq!(has(&world, "tent"), stays);
            assert_eq!(reads_since(asset, 0), 1);
        });
    }
}

/// Its cell could not come back with a value that a level's file cannot hold.
#[test]
fn what_cannot_be_read_back_stays() {
    for is_off in [true, false] {
        each_way("not a number", |load, asset| {
            let (mut world, mut streaming) = camp(load, asset);
            write(&mut world, "tent", |mesh| mesh.shade = f32::NAN);
            if is_off {
                layers::set_on(&world, "quest", false);
                go(&mut streaming, &mut world, 0.0);
            } else {
                go(&mut streaming, &mut world, 5000.0);
            }
            assert_eq!(ids(&world), ["tent"]);
            layers::set_on(&world, "quest", true);
            go(&mut streaming, &mut world, 0.0);
            assert_eq!(ids(&world), ["mate", "tent"]);
        });
    }
}

/// Too far from its place, or where nothing that changed may leave: a layer takes
/// it out all the same, and once that is on again it stays as it did before.
#[test]
fn what_only_a_layer_takes_out_stays_when_that_is_on_again() {
    each_way("away", |load, asset| {
        for may_leave in [true, false] {
            let (mut world, mut streaming) = camp_where(may_leave, load, asset);
            lift(&mut world, "tent", if may_leave { 700.0 } else { 0.5 });
            layers::set_on(&world, "quest", false);
            go(&mut streaming, &mut world, 0.0);
            assert_eq!(ids(&world), [""; 0]);
            layers::set_on(&world, "quest", true);
            go(&mut streaming, &mut world, 0.0);
            go(&mut streaming, &mut world, 5000.0);
            assert_eq!(ids(&world), ["tent"]);
        }
    });
}
