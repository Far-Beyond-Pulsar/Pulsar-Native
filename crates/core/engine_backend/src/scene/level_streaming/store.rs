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

pub(super) fn encode(cell: &SceneFile) -> serde_json::Result<Vec<u8>> {
    let locked = cell.objects.iter().enumerate();
    serde_json::to_vec(&CellOut {
        objects: &cell.objects,
        locked: locked
            .filter_map(|(at, object)| object.locked.then_some(at))
            .collect(),
        components: &cell.components,
    })
}

/// `level`: an empty part of the level, for its format.
pub(super) fn decode(level: &SceneFile, bytes: &[u8]) -> Result<SceneFile, String> {
    let mut cell: CellIn = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    for at in cell.locked {
        if let Some(object) = cell.objects.get_mut(at) {
            object.locked = true;
        }
    }
    Ok(part_of(level, cell.objects, cell.components))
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
            if answer.send((cell, objects.map(Arc::new))).is_err() {
                return;
            }
        }
    })?;
    Ok(CellStore { wanted, read })
}

#[cfg(test)]
mod tests {
    use super::*;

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
