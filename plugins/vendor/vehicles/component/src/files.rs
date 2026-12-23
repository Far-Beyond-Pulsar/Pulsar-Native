//! The project's vehicle files, read on a worker, resolved once and shared by
//! every object that uses them.
//!
//! A file is found by the id it carries first, so one that was moved is still
//! found, then by where it was.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, LazyLock};

use engine_fs::{FileIndexQuery, ProjectFileIndex, virtual_fs};
use parking_lot::Mutex;
use skeletal_assets::assets::SkeletonAsset;
use skeletal_assets::skmesh::SkeletalMeshAsset;
use vehicles_assets::resolved::ResolvedVehicle;
use vehicles_assets::{
    Document, ENGINE_EXTENSION, Files, Finding, Overrides, Reference, VEHICLE_EXTENSION,
    VehicleFile, WHEEL_EXTENSION, resolve, validate_vehicle,
};
use vehicles_sim::spec::ContactKind;

const EXTENSIONS: [&str; 3] = [VEHICLE_EXTENSION, ENGINE_EXTENSION, WHEEL_EXTENSION];

fn is_ours(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| EXTENSIONS.iter().any(|ours| ours.eq_ignore_ascii_case(e)))
}

/// `text`, as a property holds it: a path, or an asset's id.
pub fn reference(text: &str) -> Reference {
    let text = text.trim();
    if text.contains(['/', '\\', '.']) {
        Reference::new("", text.replace('\\', "/"))
    } else {
        Reference::new(text, "")
    }
}

/// The files of the project at a folder, for [`resolve`]. It reads them, so it
/// is made and asked on a worker.
pub struct ProjectFiles {
    root: PathBuf,
    index: Option<Arc<ProjectFileIndex>>,
    /// This plugin's files by their id, looked through when the index does
    /// not know one.
    ids: OnceCell<BTreeMap<String, String>>,
    /// Every file asked for, found or not.
    used: RefCell<BTreeSet<String>>,
}

impl ProjectFiles {
    pub fn new(root: PathBuf) -> Self {
        let index = engine_fs::open_project_file_index(&root).unwrap_or_else(|error| {
            tracing::warn!("vehicles: the project's files cannot be listed: {error}");
            None
        });
        Self {
            root,
            index,
            ids: OnceCell::new(),
            used: RefCell::default(),
        }
    }

    fn is_file(&self, path: &str) -> bool {
        virtual_fs::is_file(&self.root.join(path))
    }

    fn relative(&self, path: &Path) -> String {
        let inside = path.strip_prefix(&self.root).unwrap_or(path);
        inside.to_string_lossy().replace('\\', "/")
    }

    /// The files that carry `id`.
    fn carrying(&self, id: &str) -> Vec<String> {
        let index = self.index.as_ref();
        let indexed = index.and_then(|index| index.paths_for_asset_id(id).ok());
        let indexed = indexed.unwrap_or_default();
        let mut found: Vec<String> = indexed
            .iter()
            .map(|path| self.relative(path))
            .filter(|path| self.is_file(path))
            .collect();
        if found.is_empty() {
            found.extend(self.own_ids().get(id).cloned());
        }
        found
    }

    fn own_ids(&self) -> &BTreeMap<String, String> {
        self.ids.get_or_init(|| {
            let mut ids = BTreeMap::new();
            let Some(index) = &self.index else {
                return ids;
            };
            for extension in EXTENSIONS {
                let query = FileIndexQuery {
                    extension: Some(extension.into()),
                    ..FileIndexQuery::default()
                };
                let mut files = index.query(&query).unwrap_or_default();
                files.sort_by(|a, b| a.path.cmp(&b.path));
                for file in files {
                    let text = virtual_fs::read_to_string(&self.root.join(&file.path));
                    let read = text.ok().and_then(|text| id_of(&text));
                    if let Some(id) = read {
                        ids.entry(id).or_insert(file.path);
                    }
                }
            }
            ids
        })
    }
}

fn id_of(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let id = value.get("id")?.as_str()?;
    (!id.is_empty()).then(|| id.to_owned())
}

impl Files for ProjectFiles {
    fn path(&self, reference: &Reference) -> Option<String> {
        let mut found = Vec::new();
        if !reference.id.is_empty() {
            found = self.carrying(&reference.id);
        }
        let hint = &reference.hint;
        // Two copies of a file carry one id: the one that was meant.
        let path = if found.iter().any(|path| path == hint) {
            Some(hint.clone())
        } else {
            found.into_iter().next()
        };
        let path = path.or_else(|| {
            if hint.is_empty() {
                return None;
            }
            self.used.borrow_mut().insert(hint.clone());
            // In a packaged game a file is where it was, under `assets/`.
            let places = [hint.clone(), format!("assets/{hint}")];
            places.into_iter().find(|place| self.is_file(place))
        });
        self.used.borrow_mut().extend(path.clone());
        path
    }

    fn text(&self, path: &str) -> Option<String> {
        virtual_fs::read_to_string(&self.root.join(path)).ok()
    }
}

/// What an object asks for: the files, as its component names them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Order {
    pub vehicle: String,
    /// Instead of the vehicle's own; empty: its own.
    pub engine: String,
    pub wheel: String,
    /// Wheels find the ground with a line, whatever their files say.
    pub rays: bool,
}

/// A vehicle ready to be driven.
#[derive(Debug)]
pub struct Loaded {
    pub vehicle: ResolvedVehicle,
    /// What is wrong and does not stop it.
    pub findings: Vec<Finding>,
}

pub type Outcome = Result<Arc<Loaded>, String>;

struct Read {
    outcome: Outcome,
    files: BTreeSet<String>,
}

enum Entry {
    Reading(Receiver<Read>),
    Known(Read),
}

#[derive(Default)]
struct Library {
    /// Of one project: its folder.
    root: PathBuf,
    known: HashMap<Order, Entry>,
}

static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(Mutex::default);
static REVISION: AtomicU64 = AtomicU64::new(1);

/// Moves when a file that was read may say something else now.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

fn project() -> PathBuf {
    let path = engine_state::get_project_path();
    path.map(PathBuf::from).unwrap_or_default()
}

/// What `order` makes; `None` while it is being read.
pub fn get(order: &Order) -> Option<Outcome> {
    let root = project();
    let mut library = LIBRARY.lock();
    if library.root != root {
        *library = Library {
            root,
            known: HashMap::new(),
        };
    }
    let Library { root, known } = &mut *library;
    if !known.contains_key(order) {
        let (send, receive) = channel();
        let (root, asked) = (root.clone(), order.clone());
        rayon::spawn(move || _ = send.send(read(root, &asked)));
        known.insert(order.clone(), Entry::Reading(receive));
    }
    let entry = known.get_mut(order)?;
    if let Entry::Reading(receive) = entry {
        *entry = Entry::Known(match receive.try_recv() {
            Ok(read) => read,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Read {
                outcome: Err("reading it stopped half way".into()),
                files: BTreeSet::new(),
            },
        });
    }
    match entry {
        Entry::Known(read) => Some(read.outcome.clone()),
        Entry::Reading(_) => None,
    }
}

/// The file at `path` changed: what is made of it is read again. How many
/// vehicles that is.
pub fn changed(path: &Path) -> usize {
    if !is_ours(path) {
        return 0;
    }
    let mut library = LIBRARY.lock();
    let Library { root, known } = &mut *library;
    let before = known.len();
    known.retain(|_, entry| match entry {
        // It may be the file that was missing, or carry the id that was.
        Entry::Known(read) if read.outcome.is_err() => false,
        Entry::Known(read) => {
            let is_it = |file: &String| path == root.join(file) || path == Path::new(file);
            !read.files.iter().any(is_it)
        }
        // It may have been read already.
        Entry::Reading(_) => false,
    });
    let gone = before - known.len();
    if gone > 0 {
        REVISION.fetch_add(1, Ordering::AcqRel);
    }
    gone
}

/// Files moved: every name is looked up again.
pub fn moved() -> usize {
    let mut library = LIBRARY.lock();
    let gone = library.known.len();
    library.known.clear();
    if gone > 0 {
        REVISION.fetch_add(1, Ordering::AcqRel);
    }
    gone
}

fn read(root: PathBuf, order: &Order) -> Read {
    let files = ProjectFiles::new(root);
    let outcome = load(&files, order);
    let mut files = files.used.into_inner();
    files.insert(order.vehicle.clone());
    Read {
        outcome: outcome.map(Arc::new),
        files,
    }
}

fn load(files: &ProjectFiles, order: &Order) -> Result<Loaded, String> {
    let path = files.path(&reference(&order.vehicle));
    let path = path.ok_or("the file is not in the project: pick another one")?;
    let text = files.text(&path).ok_or("the file cannot be read")?;
    let file = VehicleFile::load(&text).map_err(|error| error.to_string())?;
    let instead = |name: &String| (!name.trim().is_empty()).then(|| reference(name));
    let overrides = Overrides {
        engine: instead(&order.engine),
        wheel: instead(&order.wheel),
    };
    let resolved = resolve(&file, files, &overrides).map_err(|error| error.to_string())?;
    let mut findings = validate_vehicle(&file, files);
    for missing in resolved.missing {
        if !findings.contains(&missing) {
            findings.push(missing);
        }
    }
    let mut vehicle = resolved.vehicle;
    if order.rays {
        let spec = Arc::make_mut(&mut vehicle.spec);
        for wheel in &mut spec.wheels {
            wheel.contact = ContactKind::Ray;
        }
    }
    Ok(Loaded { vehicle, findings })
}

/// The bones of a skinned mesh: id by name. Read on a worker.
pub fn bone_ids(mesh: String) -> Receiver<HashMap<String, String>> {
    let (send, receive) = channel();
    let root = project();
    rayon::spawn(move || {
        let files = ProjectFiles::new(root);
        let names = names_in(&files, &mesh).unwrap_or_else(|why| {
            tracing::warn!("vehicles: the bones of `{mesh}` cannot be read: {why}");
            HashMap::new()
        });
        let _ = send.send(names);
    });
    receive
}

fn names_in(files: &ProjectFiles, mesh: &str) -> Result<HashMap<String, String>, String> {
    let path = files.path(&reference(mesh)).ok_or("the mesh is missing")?;
    let bytes = virtual_fs::read_file(&files.root.join(path)).map_err(|e| e.to_string())?;
    let mesh = SkeletalMeshAsset::decode(&bytes)?;
    let skeleton = mesh.skeleton.ok_or("the mesh has no skeleton")?;
    let path = files.path(&Reference::new(skeleton.as_str(), ""));
    let text = path.and_then(|path| files.text(&path));
    let skeleton = SkeletonAsset::parse(&text.ok_or("its skeleton is missing")?)?;
    let bones = skeleton.bones.into_iter();
    Ok(bones.map(|bone| (bone.name, bone.id)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLES: [(&str, &str); 3] = [
        (
            "cars/hatchback.vehicle",
            include_str!("../../examples_assets/examples/vehicles/hatchback.vehicle"),
        ),
        (
            "parts/deep/moved.vwheel",
            include_str!("../../examples_assets/examples/wheels/road16.vwheel"),
        ),
        (
            "engine.vengine",
            include_str!("../../examples_assets/examples/engines/small_petrol.vengine"),
        ),
    ];

    /// None of the files is where the vehicle says.
    #[test]
    fn a_moved_file_is_found_by_its_id() {
        let project = tempfile::tempdir().unwrap();
        let root = engine_fs::virtual_fs::canonicalize(project.path()).unwrap();
        for (path, text) in EXAMPLES {
            let path = root.join(path);
            virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
            virtual_fs::write_file(&path, text.as_bytes()).unwrap();
        }
        let order = Order {
            vehicle: "cars/hatchback.vehicle".into(),
            rays: true,
            ..Order::default()
        };
        let read = read(root.clone(), &order);
        let loaded = read.outcome.unwrap();
        let spec = &loaded.vehicle.spec;
        assert_eq!(spec.wheels.len(), 4);
        assert!(spec.drive.is_some(), "{:?}", loaded.findings);
        assert!(spec.wheels.iter().all(|w| w.contact == ContactKind::Ray));
        assert!(read.files.contains("parts/deep/moved.vwheel"));

        let by_id = Order {
            vehicle: "7e1c0000-0003-4a00-9000-000000000001".into(),
            ..Order::default()
        };
        assert!(super::read(root.clone(), &by_id).outcome.is_ok());

        let gone = Order {
            vehicle: "cars/other.vehicle".into(),
            ..Order::default()
        };
        let read = super::read(root, &gone);
        assert!(read.outcome.unwrap_err().contains("not in the project"));
        assert!(read.files.contains("cars/other.vehicle"));
    }
}
