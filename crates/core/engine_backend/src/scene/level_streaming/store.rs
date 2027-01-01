//! The objects of the cells that are out, on disk instead of in memory.
//!
//! [`StreamedCells::keep_on_disk`] writes every cell of a split level to one
//! file and lets go of them. While the level plays, a thread of its own reads
//! a cell when it is wanted ([`CellStore`]). The file belongs to this one load
//! of the level (a saved game changes what is in the cells): its name goes as
//! soon as it is open, and its bytes with the last handle, however the program
//! ends.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;

use engine_fs::virtual_fs;
use pulsar_scene::format::{SceneFile, SceneObject};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::plan::{part_of, StreamedCells};
use crate::scene::game_hooks;
use crate::scene::runtime_level::{component_records_of, persisted_components};

/// Where a cell is in the file.
#[derive(Clone, Copy, Debug)]
pub(super) struct Extent {
    pub(super) at: u64,
    pub(super) len: usize,
}

impl Extent {
    pub(super) fn bytes(&self) -> u64 {
        self.len as u64
    }
}

/// A cell as it is written. `SceneFile` and `SceneObject` leave out, when they
/// are written, what only the editor's own writer writes: `components` and
/// `locked`, which the world has too.
#[derive(Serialize)]
struct CellOut<'a> {
    objects: &'a [SceneObject],
    /// The locked ones, by their place in `objects`.
    locked: Vec<usize>,
    components: &'a Value,
}

#[derive(Deserialize)]
struct CellIn {
    objects: Vec<SceneObject>,
    locked: Vec<usize>,
    components: Value,
}

impl<'a> CellOut<'a> {
    fn of(cell: &'a SceneFile) -> Self {
        let locked = cell.objects.iter().enumerate();
        Self {
            objects: &cell.objects,
            locked: locked
                .filter_map(|(at, object)| object.locked.then_some(at))
                .collect(),
            components: &cell.components,
        }
    }
}

impl CellIn {
    fn into_objects(mut self) -> (Vec<SceneObject>, Value) {
        for at in self.locked {
            if let Some(object) = self.objects.get_mut(at) {
                object.locked = true;
            }
        }
        (self.objects, self.components)
    }
}

pub(super) fn encode(cell: &SceneFile) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&CellOut::of(cell))
}

/// The objects and components of a part of a level, for a field of something that
/// is sent.
pub(super) mod part {
    use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer};

    use super::{CellIn, CellOut, SceneFile};

    pub(in super::super) fn serialize<S: Serializer>(
        part: &SceneFile,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        CellOut::of(part).serialize(to)
    }

    /// Without the level's format, which the reader has.
    pub(in super::super) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<SceneFile, D::Error> {
        let (objects, components) = CellIn::deserialize(from)?.into_objects();
        Ok(SceneFile {
            objects,
            components,
            ..SceneFile::default()
        })
    }
}

/// `level`: an empty part of the level, for its format.
pub(super) fn decode(level: &SceneFile, bytes: &[u8]) -> Result<SceneFile, String> {
    let cell: CellIn = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let (objects, components) = cell.into_objects();
    Ok(part_of(level, objects, components))
}

/// A cell's number and its objects, or why they could not be read.
pub(super) type ReadCell = (usize, Result<Arc<SceneFile>, String>);

/// What is asked of the thread that reads.
enum Asked {
    Read(usize, Extent),
    /// This cell, which was asked for before, goes before the others.
    First(usize),
}

/// The cells to read, the next one first.
#[derive(Default)]
struct Queue(VecDeque<(usize, Extent)>);

impl Queue {
    fn put(&mut self, asked: Asked) {
        match asked {
            Asked::Read(cell, extent) => self.0.push_back((cell, extent)),
            Asked::First(cell) => {
                let at = self.0.iter().position(|(of, _)| *of == cell);
                if let Some(first) = at.and_then(|at| self.0.remove(at)) {
                    self.0.push_front(first);
                }
            }
        }
    }

    /// The next one after all that was asked by now. It waits for one when
    /// there is none; `None` when nobody will ask any more.
    fn next(&mut self, asked: &Receiver<Asked>) -> Option<(usize, Extent)> {
        while self.0.is_empty() {
            self.put(asked.recv().ok()?);
        }
        while let Ok(more) = asked.try_recv() {
            self.put(more);
        }
        self.0.pop_front()
    }
}

/// The file of a level's cells and the thread that reads it. The thread ends
/// when this is dropped.
pub(super) struct CellStore {
    wanted: Sender<Asked>,
    read: Receiver<ReadCell>,
}

impl CellStore {
    /// Read `cell` when its turn comes.
    pub(super) fn ask(&self, cell: usize, extent: Extent) {
        // A thread that is gone is found out by who takes the answer.
        let _ = self.wanted.send(Asked::Read(cell, extent));
    }

    /// Read `cell`, which was asked for, before the others.
    pub(super) fn hurry(&self, cell: usize) {
        let _ = self.wanted.send(Asked::First(cell));
    }

    /// The next cell that was read; `Err(Empty)` when none is there yet and
    /// `wait` is not set.
    pub(super) fn take(&self, wait: bool) -> Result<ReadCell, TryRecvError> {
        if wait {
            self.read.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            self.read.try_recv()
        }
    }
}

/// The file the cells are in.
pub(super) struct Source {
    file: Box<dyn engine_fs::ReadSeek>,
    /// The name of a file that is not kept, when it could not be taken away
    /// while the file is open.
    path: Option<PathBuf>,
}

impl Source {
    /// A file that others read too, and that stays.
    pub(super) fn shared(file: Box<dyn engine_fs::ReadSeek>) -> Self {
        Self { file, path: None }
    }

    fn read(&mut self, extent: Extent) -> std::io::Result<Vec<u8>> {
        let mut bytes = vec![0; extent.len];
        self.file.seek(SeekFrom::Start(extent.at))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = virtual_fs::delete_path(path);
        }
    }
}

impl StreamedCells {
    /// Write the cells to a file of their own in `folder` and keep in memory
    /// only where each one is. Returns the file's size. On an error (no room, a
    /// place that is not this machine's disk) the cells stay in memory and the
    /// level streams all the same. Writes the whole level: for the worker that
    /// split it.
    pub fn keep_on_disk(&mut self, folder: &Path) -> Result<u64, String> {
        profiling::profile_scope!("level_streaming::keep_on_disk");
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let Some(level) = self.cells.iter().find_map(|cell| cell.file.as_deref()) else {
            return Ok(0);
        };
        let level = part_of(level, Vec::new(), Value::Null);
        virtual_fs::create_dir_all(folder).map_err(|e| format!("{e:#}"))?;
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        // `.tmp`: what the sweep removes should a name ever stay behind.
        let path = folder.join(format!("{}.{number}.tmp", std::process::id()));
        let written = self.write(&path).and_then(|extents| {
            let file = virtual_fs::open_disk_file(&path)
                .ok_or("the file cannot be opened on this machine's disk")?;
            Ok((extents, file))
        });
        let (extents, file) = match written {
            Ok(written) => written,
            Err(error) => {
                let _ = virtual_fs::delete_path(&path);
                return Err(error);
            }
        };
        let name_stays = virtual_fs::delete_path(&path).is_err();
        let scratch = Source {
            file: Box::new(file),
            path: name_stays.then_some(path),
        };
        self.store = Some(serve(scratch, level).map_err(|e| format!("no thread to read it: {e}"))?);
        let mut size = 0;
        for (cell, extent) in self.cells.iter_mut().zip(extents) {
            size += extent.len as u64;
            cell.stored = Some(extent);
            cell.file = None;
        }
        Ok(size)
    }

    fn write(&self, path: &Path) -> Result<Vec<Extent>, String> {
        let mut out = virtual_fs::open_write(path).map_err(|e| format!("{e:#}"))?;
        let mut at = 0;
        let mut extents = Vec::with_capacity(self.cells.len());
        for cell in &self.cells {
            let file = cell
                .file
                .as_deref()
                .ok_or("the cells are on disk already")?;
            let bytes = encode(file).map_err(|e| e.to_string())?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
            extents.push(Extent {
                at,
                len: bytes.len(),
            });
            at += bytes.len() as u64;
        }
        out.finish().map_err(|e| format!("{e:#}"))?;
        Ok(extents)
    }
}

/// Ask what the components of a cell will about their assets, so that the
/// thread that brings it in finds the answers kept
/// ([`game_hooks::read_assets_ahead`]). Only what is kept for longer than one
/// load helps a cell: it is brought in whenever a viewer comes near.
fn read_assets_of(cell: &SceneFile) {
    let persisted = persisted_components(&cell.components);
    let records: Vec<_> = cell
        .objects
        .iter()
        .flat_map(|object| component_records_of(&persisted, object))
        .collect();
    let records = records
        .iter()
        .map(|record| (record.class_name.as_str(), &record.data));
    // Off the global pool: the game plays on while cells are read, and its
    // tick would wait behind these file reads. Nor on the background pool: a
    // tick that waits for this cell holds the scene, which jobs there take.
    editor_task_queue::pools::in_loading(|| {
        game_hooks::read_assets_ahead(&Default::default(), records)
    });
}

pub(super) fn serve(mut source: Source, level: SceneFile) -> std::io::Result<CellStore> {
    let (wanted, asked) = std::sync::mpsc::channel::<Asked>();
    let (answer, read) = std::sync::mpsc::channel();
    let spec = editor_task_queue::ThreadSpec::new("level-cells", editor_task_queue::ThreadRole::Io);
    editor_task_queue::spawn_thread(spec.owner("engine_backend"), move || {
        let mut queue = Queue::default();
        while let Some((cell, extent)) = queue.next(&asked) {
            profiling::profile_scope!("level_streaming::read_cell");
            let objects = source
                .read(extent)
                .map_err(|e| e.to_string())
                .and_then(|bytes| decode(&level, &bytes));
            if let Ok(cell) = &objects {
                read_assets_of(cell);
            }
            if answer.send((cell, objects.map(Arc::new))).is_err() {
                return;
            }
        }
    })?;
    Ok(CellStore { wanted, read })
}

#[cfg(test)]
mod tests {
    use super::super::plan::{Cell, StreamingSettings, Unit};
    use super::super::run::LATE_AT_ONCE;
    use super::super::{layers, Box3, LevelStreaming};
    use super::*;
    use crate::scene::{SceneWorldExt as _, SpawnObject};
    use pulsar_scenedb::{Entity, World};
    use std::collections::HashSet;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::time::{Duration, Instant};

    /// Cells that count how often one is read, each time after the test let
    /// it.
    struct Disk {
        bytes: Cursor<Vec<u8>>,
        reads: Arc<AtomicUsize>,
        may_read: Receiver<()>,
    }

    impl Read for Disk {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.bytes.read(out)
        }
    }

    impl Seek for Disk {
        /// Every read of a cell begins with one.
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            // A test that waits for what it did not let through goes on, and
            // fails.
            let _ = self.may_read.recv_timeout(Duration::from_secs(10));
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.bytes.seek(to)
        }
    }

    /// `o0`, `o1` and so on in one cell of the layer `quest`, around the
    /// middle of the level; how often it was read, and what lets a read
    /// through.
    fn on_disk(objects: usize) -> (StreamedCells, Arc<AtomicUsize>, Sender<()>) {
        in_cells(1, objects)
    }

    /// As many `objects` in each of `count` such cells.
    fn in_cells(count: usize, objects: usize) -> (StreamedCells, Arc<AtomicUsize>, Sender<()>) {
        let all = count * objects;
        let level = SceneFile {
            version: "2.3".into(),
            ..Default::default()
        };
        let ids: Vec<String> = (0..all).map(|n| format!("o{n}")).collect();
        let of = |id: &String| SceneObject {
            id: id.clone(),
            name: id.clone(),
            scale: [1.0; 3],
            ..Default::default()
        };
        let nothing = Value::Object(Default::default());
        let cell = part_of(&level, ids.iter().map(of).collect(), nothing);
        let bytes = encode(&cell).unwrap();
        let len = bytes.len();
        let reads = Arc::new(AtomicUsize::new(0));
        let (let_through, may_read) = std::sync::mpsc::channel();
        let disk = Disk {
            bytes: Cursor::new(bytes),
            reads: Arc::clone(&reads),
            may_read,
        };
        // One file for all: a unit says which objects of it are its own.
        let cell = |n: usize| Cell {
            frame: 0,
            layer: 1,
            scenery: false,
            place: (0, [n as i64, 0, 0]),
            bounds: Box3::sphere([0.0; 3], 1.0),
            solid: Box3::EMPTY,
            file: None,
            stored: Some(Extent { at: 0, len }),
            objects,
            units: n * objects..(n + 1) * objects,
        };
        let cells = StreamedCells {
            settings: StreamingSettings::DEFAULT,
            frames: Vec::new(),
            layers: vec!["quest".to_owned()],
            kept: Vec::new(),
            gone: HashSet::new(),
            cells: (0..count).map(cell).collect(),
            far: None,
            missing: None,
            units: (0..all)
                .map(|n| Unit {
                    trees: std::iter::once(n..n + 1).collect(),
                })
                .collect(),
            unit_of: ids.into_iter().zip(0..).collect(),
            classes: Default::default(),
            names: Vec::new(),
            store: Some(serve(Source::shared(Box::new(disk)), level).unwrap()),
        };
        (cells, reads, let_through)
    }

    const HERE: [[f64; 3]; 1] = [[0.0; 3]];
    const FAR: [[f64; 3]; 1] = [[5000.0, 0.0, 0.0]];

    fn everything(world: &World) -> HashSet<Entity> {
        world.descendants_of(None).into_iter().collect()
    }

    /// Steps of a tick each, until there is nothing left to do.
    fn until_settled(streaming: &mut LevelStreaming, world: &mut World, from: &[[f64; 3]]) {
        let started = Instant::now();
        while !streaming.step(world, from, Duration::ZERO) {
            assert!(started.elapsed() < Duration::from_secs(20), "it goes on");
            std::thread::yield_now();
        }
    }

    /// Three objects of the layer, in the world without their cell, after the
    /// first step with the layer off.
    fn left_of_a_layer() -> (LevelStreaming, World, Arc<AtomicUsize>, Sender<()>) {
        let (mut cells, reads, let_through) = on_disk(3);
        cells.kept = (0..3).map(|unit| (unit, true)).collect();
        let mut world = World::new();
        let settings = serde_json::json!({"layers_off_at_start": "quest"});
        layers::begin(&world, cells.layers(), &settings, Default::default());
        let mut streaming = LevelStreaming::new(cells);
        let_through.send(()).unwrap();
        assert!(streaming.bring_what_is_kept(&mut world, Duration::MAX));
        assert_eq!(everything(&world).len(), 3);
        reads.store(0, Ordering::Relaxed);
        assert!(!streaming.step(&mut world, &HERE, Duration::ZERO));
        (streaming, world, reads, let_through)
    }

    /// Jobs of the background pool take the scene's lock, and a tick may wait
    /// for a cell while it holds that lock: the cell is read without them.
    #[test]
    fn a_cell_is_read_while_every_background_job_waits() {
        let (let_go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(std::sync::Mutex::new(wait));
        // At least as many as the pool has threads.
        for _ in 0..std::thread::available_parallelism().map_or(1, usize::from) {
            let wait = wait.clone();
            editor_task_queue::pools::spawn_background(move || {
                let _ = wait.lock().unwrap().recv();
            });
        }
        let (done, read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut streaming, mut world, _, let_through) = left_of_a_layer();
            let_through.send(()).unwrap();
            until_settled(&mut streaming, &mut world, &HERE);
            done.send(()).unwrap();
        });
        // A deadline of its own: a tick that waits for the cell never returns.
        let read = read.recv_timeout(Duration::from_secs(30));
        drop(let_go);
        assert_eq!(read, Ok(()), "the cell was not read");
    }

    /// The disk is slow: the tick goes on, and the objects leave once it has
    /// read what the level says of them.
    #[test]
    fn what_is_left_of_a_layer_leaves_without_a_tick_that_waits() {
        let (mut streaming, mut world, reads, let_through) = left_of_a_layer();
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        assert_eq!(everything(&world).len(), 3);
        assert!(!streaming.is_settled(&HERE), "they are still to go");
        assert!(streaming.is_reading(), "and until then nothing is to do");

        let_through.send(()).unwrap();
        until_settled(&mut streaming, &mut world, &HERE);
        assert!(everything(&world).is_empty());
        assert_eq!(reads.load(Ordering::Relaxed), 1, "once for all");
        assert_eq!(streaming.cells_in_memory(), 0);
        assert!(streaming.is_settled(&HERE));
    }

    /// What another machine needs to know of a unit that is out, and what is
    /// heard of one, both need its cell: neither waits for the disk for it.
    #[test]
    fn scenery_is_told_and_heard_without_a_tick_that_waits() {
        let (cells, reads, let_through) = on_disk(1);
        let world = World::new();
        let mut server = LevelStreaming::new(cells);
        server.destroy(&world, "o0");
        let started = Instant::now();
        assert!(server.share(&world, false, 8, &|_| false).is_empty());
        assert!(server.share(&world, false, 8, &|_| false).is_empty());
        assert!(server.has_more_to_share());
        assert!(started.elapsed() < Duration::from_secs(5), "it waited");
        assert_eq!(reads.load(Ordering::Relaxed), 0);

        let_through.send(()).unwrap();
        let mut shared = Vec::new();
        while server.has_more_to_share() {
            assert!(started.elapsed() < Duration::from_secs(20), "it goes on");
            std::thread::yield_now();
            shared.extend(server.share(&world, false, 8, &|_| false));
        }
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].unit, "o0");
        assert_eq!(reads.load(Ordering::Relaxed), 1, "asked for once");

        let (cells, reads, let_through) = on_disk(1);
        let mut player = LevelStreaming::new(cells);
        let mut world = World::new();
        let now = shared[0].now.as_ref();
        assert_eq!(player.hear_shared(&mut world, "o0", now), Ok(false));
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        let_through.send(()).unwrap();
        while player.hear_shared(&mut world, "o0", now) != Ok(true) {
            assert!(started.elapsed() < Duration::from_secs(20), "it goes on");
            std::thread::yield_now();
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1, "asked for once");
        assert!(player.destroyed.contains("o0"), "it is gone here too");
    }

    /// The layer is on again before the disk has answered: its cell comes in
    /// from the same answer, around what never left.
    #[test]
    fn what_was_to_leave_stays_when_its_layer_is_on_again() {
        let (mut streaming, mut world, reads, let_through) = left_of_a_layer();
        let before = everything(&world);
        layers::set_on(&world, "quest", true);
        assert!(!streaming.step(&mut world, &HERE, Duration::ZERO));
        let_through.send(()).unwrap();
        until_settled(&mut streaming, &mut world, &HERE);
        assert_eq!(everything(&world), before);
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert_eq!(streaming.cells(), (1, 1));
        assert_eq!(streaming.cells_in_memory(), 1);
    }

    /// The disk answers for many cells at once: what leaves of them is spread
    /// over ticks like all other work.
    #[test]
    fn what_is_left_of_many_cells_does_not_leave_in_one_tick() {
        let (mut cells, _, let_through) = in_cells(2, 1);
        cells.kept = (0..2).map(|unit| (unit, true)).collect();
        let mut world = World::new();
        let settings = serde_json::json!({"layers_off_at_start": "quest"});
        layers::begin(&world, cells.layers(), &settings, Default::default());
        let mut streaming = LevelStreaming::new(cells);
        let let_both = || (0..2).for_each(|_| let_through.send(()).unwrap());
        let_both();
        assert!(streaming.bring_what_is_kept(&mut world, Duration::MAX));
        assert!(!streaming.step(&mut world, &HERE, Duration::ZERO));
        assert_eq!(everything(&world).len(), 2);
        let_both();
        let started = Instant::now();
        while streaming.cells_in_memory() < 2 {
            assert!(started.elapsed() < Duration::from_secs(20), "both are read");
            std::thread::yield_now();
            // Takes in what was read, and nothing out.
            streaming.is_reading();
        }
        assert!(!streaming.step(&mut world, &HERE, Duration::ZERO));
        assert_eq!(everything(&world).len(), 1);
        until_settled(&mut streaming, &mut world, &HERE);
        assert!(everything(&world).is_empty());
        assert_eq!(streaming.cells_in_memory(), 0);
    }

    /// However many cells a layer leaves objects of, a few are in memory.
    #[test]
    fn few_cells_are_read_at_once_for_what_is_left() {
        let count = 3 * LATE_AT_ONCE;
        let (mut cells, reads, let_through) = in_cells(count, 1);
        cells.kept = (0..count).map(|unit| (unit, true)).collect();
        let mut world = World::new();
        let settings = serde_json::json!({"layers_off_at_start": "quest"});
        layers::begin(&world, cells.layers(), &settings, Default::default());
        let mut streaming = LevelStreaming::new(cells);
        for _ in 0..2 * count {
            let_through.send(()).unwrap();
        }
        assert!(streaming.bring_what_is_kept(&mut world, Duration::MAX));
        assert_eq!(everything(&world).len(), count);
        let started = Instant::now();
        while !streaming.step(&mut world, &HERE, Duration::ZERO) {
            assert!(started.elapsed() < Duration::from_secs(20), "it goes on");
            // The disk is much faster than the steps.
            std::thread::sleep(Duration::from_millis(2));
            streaming.is_reading();
            assert!(streaming.cells_in_memory() <= LATE_AT_ONCE);
        }
        assert!(everything(&world).is_empty());
        assert_eq!(reads.load(Ordering::Relaxed), 2 * count);
    }

    /// A layer that is on again keeps its units, so their cells need no reading.
    #[test]
    fn nothing_more_is_read_for_a_layer_that_is_on_again() {
        const FAR: [[f64; 3]; 1] = [[1.0e6, 0.0, 0.0]];
        let count = 3 * LATE_AT_ONCE;
        let (mut cells, reads, let_through) = in_cells(count, 1);
        cells.kept = (0..count).map(|unit| (unit, true)).collect();
        let mut world = World::new();
        let settings = serde_json::json!({"layers_off_at_start": "quest"});
        layers::begin(&world, cells.layers(), &settings, Default::default());
        let mut streaming = LevelStreaming::new(cells);
        for _ in 0..count {
            let_through.send(()).unwrap();
        }
        assert!(streaming.bring_what_is_kept(&mut world, Duration::MAX));
        streaming.step(&mut world, &FAR, Duration::ZERO);
        layers::set_on(&world, "quest", true);
        // Only now does the disk answer: before, what it read would leave.
        for _ in 0..count {
            let_through.send(()).unwrap();
        }
        until_settled(&mut streaming, &mut world, &FAR);
        assert_eq!(everything(&world).len(), count, "they stay");
        let late = reads.load(Ordering::Relaxed) - count;
        assert!(late <= LATE_AT_ONCE, "{late} were read for nothing");
    }

    /// A server speaks of an object of a layer that is off here. The level's
    /// own is still in the world, and would take the server's with it.
    #[test]
    fn what_is_to_leave_gives_way_to_an_object_of_a_server() {
        let copy_of_o0 = |world: &mut World| {
            assert!(world.entity_for("o0").is_none(), "it has left");
            assert_eq!(everything(world).len(), 2, "and nothing else");
            let copy = SpawnObject::new("copy").with_id("o0");
            world.spawn_object(copy).unwrap()
        };

        // It stayed without its cell, which is being read.
        let (mut streaming, mut world, reads, let_through) = left_of_a_layer();
        let_through.send(()).unwrap();
        streaming.give_way(&mut world, "o0");
        let copy = copy_of_o0(&mut world);
        until_settled(&mut streaming, &mut world, &HERE);
        assert_eq!(everything(&world), HashSet::from([copy]));
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert_eq!(streaming.cells_in_memory(), 0);

        // It is in with its cell, and no step has seen that the layer is off.
        let (cells, _, let_through) = on_disk(3);
        let mut world = World::new();
        layers::begin(&world, cells.layers(), &Value::Null, Default::default());
        let mut streaming = LevelStreaming::new(cells);
        let_through.send(()).unwrap();
        assert!(streaming.step(&mut world, &HERE, Duration::MAX));
        streaming.give_way(&mut world, "o0");
        assert_eq!(everything(&world).len(), 3, "its layer is on");
        layers::set_on(&world, "quest", false);
        streaming.give_way(&mut world, "o0");
        let copy = copy_of_o0(&mut world);
        until_settled(&mut streaming, &mut world, &HERE);
        assert_eq!(everything(&world), HashSet::from([copy]));
        assert_eq!(streaming.cells_in_memory(), 0);
    }

    /// The disk was away for a moment. While somebody is near, the cell is not
    /// tried again; whoever comes back finds it.
    #[test]
    fn a_cell_that_could_not_be_read_is_read_when_somebody_comes_back() {
        let (mut cells, reads, let_through) = on_disk(2);
        cells.cells[0].stored.as_mut().unwrap().len += 1;
        for _ in 0..3 {
            let_through.send(()).unwrap();
        }
        let mut world = World::new();
        let mut streaming = LevelStreaming::new(cells);
        until_settled(&mut streaming, &mut world, &HERE);
        assert_eq!(streaming.changes().failed.len(), 1);
        streaming.plan.cells[0].stored.as_mut().unwrap().len -= 1;
        for _ in 0..3 {
            assert!(streaming.step(&mut world, &HERE, Duration::ZERO));
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert!(everything(&world).is_empty());

        until_settled(&mut streaming, &mut world, &FAR);
        until_settled(&mut streaming, &mut world, &HERE);
        assert_eq!(everything(&world).len(), 2);
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        assert!(streaming.changes().failed.is_empty());
    }

    /// Two objects that a script holds, far from the viewer; whether it does.
    fn held() -> (
        LevelStreaming,
        World,
        Arc<AtomicUsize>,
        Sender<()>,
        Arc<AtomicBool>,
    ) {
        let (cells, reads, let_through) = on_disk(2);
        let mut world = World::new();
        let mut streaming = LevelStreaming::new(cells);
        let holds = Arc::new(AtomicBool::new(true));
        let asked = Arc::clone(&holds);
        streaming.ask_what_is_held(move |world| {
            let all = asked.load(Ordering::Relaxed).then(|| everything(world));
            all.unwrap_or_default()
        });
        let_through.send(()).unwrap();
        assert!(streaming.step(&mut world, &HERE, Duration::MAX));
        assert!(streaming.step(&mut world, &FAR, Duration::MAX));
        assert_eq!(everything(&world).len(), 2);
        assert_eq!(streaming.cells_in_memory(), 0);
        reads.store(0, Ordering::Relaxed);
        (streaming, world, reads, let_through, holds)
    }

    /// The script let go of them, and it is time to look.
    fn look(streaming: &mut LevelStreaming, world: &mut World, holds: &AtomicBool) {
        holds.store(false, Ordering::Relaxed);
        streaming.follow_frames(world, Duration::from_secs(5));
        assert!(!streaming.step(world, &FAR, Duration::ZERO));
        assert_eq!(everything(world).len(), 2, "the disk has not answered");
        assert!(!streaming.is_settled(&FAR));
        assert!(streaming.is_reading());
    }

    /// A script takes hold of them again before the disk has answered.
    #[test]
    fn what_is_held_again_while_its_cell_is_read_waits_on() {
        let (mut streaming, mut world, reads, let_through, holds) = held();
        look(&mut streaming, &mut world, &holds);
        holds.store(true, Ordering::Relaxed);
        let_through.send(()).unwrap();
        until_settled(&mut streaming, &mut world, &FAR);
        assert_eq!(everything(&world).len(), 2);
        assert_eq!(streaming.cells_in_memory(), 0);

        look(&mut streaming, &mut world, &holds);
        let_through.send(()).unwrap();
        until_settled(&mut streaming, &mut world, &FAR);
        assert!(everything(&world).is_empty());
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        assert_eq!(streaming.cells_in_memory(), 0);
        streaming.follow_frames(&world, Duration::from_secs(5));
        assert!(streaming.is_settled(&FAR), "nothing waits any more");
    }

    /// Nothing says what play changed in them, so they stay, and the disk is
    /// not asked for each of them, nor ever again.
    #[test]
    fn what_was_held_of_a_cell_that_cannot_be_read_stays() {
        let (mut streaming, mut world, reads, let_through, holds) = held();
        let stored = &mut streaming.plan.cells[0].stored;
        stored.as_mut().unwrap().len += 1;
        look(&mut streaming, &mut world, &holds);
        let_through.send(()).unwrap();
        until_settled(&mut streaming, &mut world, &FAR);
        for _ in 0..2 {
            assert_eq!(everything(&world).len(), 2);
            assert_eq!(reads.load(Ordering::Relaxed), 1);
            streaming.follow_frames(&world, Duration::from_secs(5));
            assert!(streaming.is_settled(&FAR));
        }
    }

    #[test]
    fn what_is_in_a_hurry_is_read_first() {
        let (ask, asked) = std::sync::mpsc::channel();
        let extent = Extent { at: 0, len: 0 };
        let mut queue = Queue::default();
        for cell in 0..4 {
            ask.send(Asked::Read(cell, extent)).unwrap();
        }
        // The last one is read already.
        for cell in [2, 9] {
            ask.send(Asked::First(cell)).unwrap();
        }
        let mut next = || queue.next(&asked).map(|(cell, _)| cell);
        assert_eq!([next(), next()], [Some(2), Some(0)]);
        ask.send(Asked::First(3)).unwrap();
        drop(ask);
        assert_eq!([next(), next(), next()], [Some(3), Some(1), None]);
    }

    /// A save compares the world with the level's own file: a value that comes
    /// back a little different would be taken for a change of the player's.
    /// A step with a budget goes on while the disk is busy.
    #[test]
    fn a_step_returns_while_its_cell_is_read() {
        let (cells, reads, let_through) = on_disk(1);
        let mut world = World::new();
        let mut streaming = LevelStreaming::new(cells);
        for _ in 0..3 {
            assert!(!streaming.step(&mut world, &HERE, Duration::ZERO));
        }
        assert!(streaming.is_reading());
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        assert!(world.entity_for("o0").is_none());
        let_through.send(()).unwrap();
        assert!(streaming.step(&mut world, &HERE, Duration::MAX));
        assert!(world.entity_for("o0").is_some());
    }

    /// A client hears of many objects of one cell in a tick, and keeps each.
    #[test]
    fn a_cell_is_read_once_for_all_that_is_kept_of_it_in_a_tick() {
        let (cells, reads, let_through) = on_disk(4);
        for _ in 0..4 {
            let_through.send(()).unwrap();
        }
        let mut world = World::new();
        let mut streaming = LevelStreaming::new(cells);
        for id in ["o0", "o1", "o2", "o3"] {
            assert!(streaming.keep(&mut world, id));
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        streaming.follow(&world);
        assert_eq!(streaming.cells_in_memory(), 0);
    }

    /// Nobody waits for the same broken cell once for each object of it.
    #[test]
    fn a_cell_that_cannot_be_read_is_tried_once_for_a_save() {
        let (mut cells, reads, let_through) = on_disk(4);
        cells.kept = (0..4).map(|unit| (unit, true)).collect();
        cells.cells[0].stored.as_mut().unwrap().len += 1;
        for _ in 0..4 {
            let_through.send(()).unwrap();
        }
        let mut world = World::new();
        let mut streaming = LevelStreaming::new(cells);
        assert!(streaming.bring_what_is_kept(&mut world, Duration::MAX));
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert!(world.entity_for("o0").is_none());
    }

    /// What a save speaks of comes in a unit at a time, and goes so with its
    /// layer. Its cell is read once for each, however many units it has.
    #[test]
    fn a_cell_is_read_once_for_all_that_stays_of_it() {
        let (mut cells, reads, let_through) = on_disk(5);
        cells.kept = (0..4).map(|unit| (unit, true)).collect();
        let mut world = World::new();
        let settings = serde_json::json!({"layers_off_at_start": "quest"});
        layers::begin(&world, cells.layers(), &settings, Default::default());
        let mut streaming = LevelStreaming::new(cells);
        let_through.send(()).unwrap();
        let here = |world: &World| world.descendants_of(None).len();
        for units in 1..=4 {
            let done = streaming.bring_what_is_kept(&mut world, Duration::ZERO);
            assert_eq!((done, here(&world)), (units == 4, units));
        }
        assert!(streaming.bring_what_is_kept(&mut world, Duration::ZERO));
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert_eq!(streaming.cells_in_memory(), 0);

        assert!(!streaming.step(&mut world, &HERE, Duration::ZERO));
        assert_eq!(here(&world), 4);
        let_through.send(()).unwrap();
        while streaming.is_reading() {
            std::thread::yield_now();
        }
        for left in (0..4).rev() {
            assert!(!streaming.is_settled(&HERE));
            streaming.step(&mut world, &HERE, Duration::ZERO);
            assert_eq!(here(&world), left);
        }
        assert!(streaming.step(&mut world, &HERE, Duration::MAX));
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        assert_eq!(streaming.cells_in_memory(), 0);
    }

    #[test]
    fn a_cell_is_read_back_exactly() {
        let object = SceneObject {
            id: "a".into(),
            locked: true,
            visible: false,
            position: [0.1 + 0.2, 6_371_000.123_456_789, -1.0e-17],
            rotation: [0.1, 1.0 / 3.0, 0.0],
            props: [("k".to_owned(), serde_json::json!({"z": 1, "a": 0.7}))].into(),
            component_instances: Some(serde_json::json!([{"class_name": "C"}])),
            ..Default::default()
        };
        let free = SceneObject {
            id: "b".into(),
            parent: Some("a".into()),
            ..Default::default()
        };
        let level = SceneFile {
            version: "2.3".into(),
            ..Default::default()
        };
        let components = serde_json::json!({"a": [{"class_name": "C", "data": {"x": 0.1}}]});
        let cell = part_of(&level, vec![object, free], components);
        let back = decode(&level, &encode(&cell).unwrap()).unwrap();
        assert_eq!(format!("{back:?}"), format!("{cell:?}"));
    }
}
