//! A packaged game with a level that is split into regions, on a disk where every
//! read takes 200 ms longer. Things come later, and no tick waits for them.

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use installed_plugins as _;

use engine_backend::scene::level_streaming::sources::{self, StreamingSource};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_fs::providers::{FsEntry, FsMetadata, FsProvider, LocalFsProvider, ReadSeek};
use pulsar_game::standalone::{self, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::SharedCell;
use pulsar_world_registry::pulsar_scene_model::Transform;
use pulsar_world_registry::SessionKind;

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
#[path = "common/stress_town.rs"]
mod stress_town;
use stress_town::{content, falls, new_game, wrong_around, NEAR, SPEED};

/// How long the viewer flies on each disk, seconds.
const FLIGHT: f64 = 12.0;
/// The crates over the way that is flown on the slow disk.
const CRATES: usize = 20;

/// How much longer a read takes on the slow disk, ms.
const SLOW: u64 = 200;
/// How much longer it takes now.
static DELAY: AtomicU64 = AtomicU64::new(0);
static READS: AtomicUsize = AtomicUsize::new(0);

fn wait_for_the_disk() {
    let delay = DELAY.load(Ordering::Relaxed);
    if delay > 0 {
        READS.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(delay));
    }
}

/// The disk, slower.
struct Slow(LocalFsProvider);

struct SlowFile(Box<dyn ReadSeek>);

impl std::io::Read for SlowFile {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        wait_for_the_disk();
        self.0.read(out)
    }
}

impl std::io::Seek for SlowFile {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

impl FsProvider for Slow {
    fn read_file(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
        wait_for_the_disk();
        self.0.read_file(path)
    }
    fn write_file(&self, path: &Path, content: &[u8]) -> anyhow::Result<()> {
        self.0.write_file(path, content)
    }
    fn write_file_atomically(&self, path: &Path, content: &[u8]) -> anyhow::Result<()> {
        self.0.write_file_atomically(path, content)
    }
    fn create_file(&self, path: &Path, content: &[u8]) -> anyhow::Result<()> {
        self.0.create_file(path, content)
    }
    fn open_read(&self, path: &Path) -> anyhow::Result<Box<dyn ReadSeek>> {
        Ok(Box::new(SlowFile(self.0.open_read(path)?)))
    }
    fn delete_path(&self, path: &Path) -> anyhow::Result<()> {
        self.0.delete_path(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
        self.0.rename(from, to)
    }
    fn list_dir(&self, path: &Path) -> anyhow::Result<Vec<FsEntry>> {
        self.0.list_dir(path)
    }
    fn create_dir_all(&self, path: &Path) -> anyhow::Result<()> {
        self.0.create_dir_all(path)
    }
    fn exists(&self, path: &Path) -> anyhow::Result<bool> {
        self.0.exists(path)
    }
    fn metadata(&self, path: &Path) -> anyhow::Result<FsMetadata> {
        self.0.metadata(path)
    }
    fn canonicalize(&self, path: &Path) -> anyhow::Result<std::path::PathBuf> {
        self.0.canonicalize(path)
    }
    fn is_symlink(&self, path: &Path) -> anyhow::Result<bool> {
        self.0.is_symlink(path)
    }
}

fn crate_name(n: usize) -> String {
    format!("crate_{n}")
}

#[test]
fn a_slow_disk_makes_things_late_and_never_stops_the_game() {
    // Crates along the way, which wait for ground that is not there yet.
    let crates = (0..CRATES).map(|n| falls(&crate_name(n), [n as f64 * 25.0 - 780.0, 12.0, 504.0]));
    let out = tempfile::tempdir().expect("a folder");
    let (content, town) = content(out.path(), crates.collect());
    engine_fs::virtual_fs::set_provider(Arc::new(Slow(LocalFsProvider::new())));
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");
    let mut game = new_game(SessionKind::Standalone);
    game.set_save_dir(content.root().join("../saves"));
    standalone::start_game(&mut game, &content);
    game.process_level_requests().expect("the level loads");
    game.set_blocking_level_loads(false);
    let world = |game: &TickLoop, at: [f64; 3], id: Option<sources::SourceId>| {
        let store = game.scene_store.read_traced();
        let source = StreamingSource {
            velocity: [SPEED, 0.0, 0.0],
            ..StreamingSource::at(at)
        };
        match id {
            Some(id) => {
                sources::set(&store.world, id, source);
                id
            }
            None => sources::add(&store.world, source),
        }
    };
    let mut crates_low = f64::MAX;
    // The same way on this disk and on the slow one, in fresh country each time.
    for (delay, from, z) in [(0, -800.0, -500.0), (SLOW, -800.0, 500.0)] {
        DELAY.store(delay, Ordering::Relaxed);
        READS.store(0, Ordering::Relaxed);
        let source = world(&game, [from, 10.0, z], None);
        let mut ticks = Vec::new();
        let (mut late, mut due) = (Vec::new(), Instant::now());
        let steps = (FLIGHT / HEADLESS_STEP.as_secs_f64()) as usize;
        for step in 0..steps {
            let at = [
                from + SPEED * step as f64 * HEADLESS_STEP.as_secs_f64(),
                10.0,
                z,
            ];
            world(&game, at, Some(source));
            let began = Instant::now();
            game.tick_once();
            ticks.push(began.elapsed().as_secs_f64() * 1000.0);
            if step % 60 == 0 {
                late.push(wrong_around(&game, &town, at).len());
            }
            due += HEADLESS_STEP;
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        // It stops there: how long until all is there?
        let end = [from + SPEED * FLIGHT, 10.0, z];
        let stopped = Instant::now();
        while !wrong_around(&game, &town, end).is_empty() && stopped.elapsed().as_secs() < 30 {
            let began = Instant::now();
            game.tick_once();
            ticks.push(began.elapsed().as_secs_f64() * 1000.0);
            std::thread::sleep(HEADLESS_STEP.saturating_sub(began.elapsed()));
        }
        let caught_up = stopped.elapsed();
        let wrong = wrong_around(&game, &town, end).len();
        ticks.sort_by(f64::total_cmp);
        println!(
            "{delay} ms more per read: {} slow reads, ticks median {:.2} ms, 99 % {:.2}, longest \
             {:.1}; missing within {NEAR} m, each second: {late:?}; all there {:.1} s after the \
             stop, {wrong} still wrong",
            READS.load(Ordering::Relaxed),
            ticks[ticks.len() / 2],
            ticks[ticks.len() * 99 / 100],
            ticks.last().unwrap(),
            caught_up.as_secs_f64()
        );
        assert_eq!(wrong, 0, "it all comes in the end");
        let read = READS.load(Ordering::Relaxed);
        assert!(delay == 0 || read > 10, "the slow disk was read: {read}");
        let longest = ticks.last().expect("there were ticks");
        assert!(
            *longest < SLOW as f64,
            "a tick took as long as a read: {longest} ms"
        );
        let store = game.scene_store.read_traced();
        for n in 0..CRATES {
            let entity = engine_backend::scene::first_entity_named(&store.world, &crate_name(n));
            let transform = entity.and_then(|it| store.world.get::<Transform>(it));
            let height = SharedCell::load(transform.expect("it is there")).position[1];
            crates_low = crates_low.min(height);
        }
    }
    DELAY.store(0, Ordering::Relaxed);
    println!("lowest crate {crates_low:.2} m");
    assert!(crates_low > 0.3, "a crate fell through: {crates_low}");
}
