//! The project's files as the test bench and the pickers need them: which
//! vehicles there are, and which physics material is which surface.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::FileIndexQuery;
use gpui::{Context, Task};
use rust_i18n::t;
use ui_common::in_task::InTask as _;
use vehicles_assets::vehicle::VehicleFile;
use vehicles_assets::{
    Document, ENGINE_EXTENSION, Files, Reference, VEHICLE_EXTENSION, WHEEL_EXTENSION,
};

/// The extension of physics materials, whose `surface` names a surface.
pub const MATERIAL_EXTENSION: &str = "physmat";

/// File events closer together than this are one change.
const SETTLE: Duration = Duration::from_millis(400);

/// A look at the project. Made and asked on a worker thread: it reads files.
#[derive(Debug, Default)]
pub struct Project {
    pub root: PathBuf,
    /// The plugin's own files by their id.
    ids: BTreeMap<String, String>,
    /// `.vehicle` files, sorted, project-relative.
    pub vehicles: Vec<String>,
    /// Physics materials, sorted: project-relative path and surface name.
    pub materials: Vec<(String, String)>,
}

fn text_of(value: &serde_json::Value, field: &str) -> String {
    value[field].as_str().unwrap_or_default().to_owned()
}

impl Project {
    /// Whether a change of `path` makes a look at the project out of date.
    pub fn is_about(path: &Path) -> bool {
        let extension = path.extension().and_then(|e| e.to_str());
        extension.is_some_and(|e| {
            [
                WHEEL_EXTENSION,
                ENGINE_EXTENSION,
                VEHICLE_EXTENSION,
                MATERIAL_EXTENSION,
            ]
            .contains(&e)
        })
    }

    /// The project at `root`, without a look at its files: enough to find what
    /// a reference to another plugin's asset names.
    pub fn at(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            ..Self::default()
        }
    }

    pub fn read(root: &Path) -> Self {
        let mut this = Self::at(root);
        for extension in [WHEEL_EXTENSION, ENGINE_EXTENSION, VEHICLE_EXTENSION] {
            for path in this.with_extension(extension) {
                let Some(file) = this.json(&path) else {
                    continue;
                };
                let id = text_of(&file, "id");
                if !id.is_empty() {
                    this.ids.entry(id).or_insert_with(|| path.clone());
                }
                if extension == VEHICLE_EXTENSION {
                    this.vehicles.push(path);
                }
            }
        }
        for path in this.with_extension(MATERIAL_EXTENSION) {
            let Some(file) = this.json(&path) else {
                continue;
            };
            let surface = Some(text_of(&file, "surface")).filter(|s| !s.is_empty());
            let surface = surface.unwrap_or_else(|| "default".into());
            this.materials.push((path, surface));
        }
        this
    }

    fn with_extension(&self, extension: &str) -> Vec<String> {
        let query = FileIndexQuery {
            extension: Some(extension.into()),
            ..FileIndexQuery::default()
        };
        let index = engine_fs::open_project_file_index(&self.root);
        let found = index.and_then(|index| index.map_or(Ok(Vec::new()), |i| i.query(&query)));
        let mut paths: Vec<_> = match found {
            Ok(files) => files.into_iter().map(|file| file.path).collect(),
            Err(error) => {
                tracing::warn!("vehicles: the project's files cannot be listed: {error}");
                Vec::new()
            }
        };
        paths.sort();
        paths
    }

    fn json(&self, path: &str) -> Option<serde_json::Value> {
        serde_json::from_str(&self.text(path)?).ok()
    }

    /// The physics material that is `surface`.
    pub fn material_of(&self, surface: &str) -> Option<&str> {
        let found = self.materials.iter().find(|(_, name)| name == surface);
        found.map(|(path, _)| path.as_str())
    }

    /// `path` as the project's files name it.
    pub fn relative(root: Option<&Path>, path: &Path) -> String {
        let inside = root.and_then(|root| path.strip_prefix(root).ok());
        inside.unwrap_or(path).to_string_lossy().replace('\\', "/")
    }

    /// Whether the vehicle at `vehicle` names the file at `path`.
    pub fn names(&self, vehicle: &str, path: &str) -> bool {
        let file = self.text(vehicle).and_then(|t| VehicleFile::load(&t).ok());
        file.is_some_and(|file| {
            let wheels = file.axles.iter().map(|axle| &axle.wheel);
            wheels
                .chain(&file.engine)
                .any(|named| self.path(named).as_deref() == Some(path))
        })
    }

    /// The first vehicle that names the file at `path`.
    pub fn vehicle_with(&self, path: &str) -> Option<&str> {
        let mut vehicles = self.vehicles.iter();
        let found = vehicles.find(|vehicle| self.names(vehicle, path));
        found.map(String::as_str)
    }
}

impl Files for Project {
    fn path(&self, reference: &Reference) -> Option<String> {
        if let Some(path) = self.ids.get(&reference.id) {
            return Some(path.clone());
        }
        if !reference.id.is_empty() {
            let index = engine_fs::open_project_file_index(&self.root)
                .ok()
                .flatten();
            let paths = index.and_then(|i| i.paths_for_asset_id(&reference.id).ok());
            if let Some(path) = paths.and_then(|paths| paths.into_iter().next()) {
                return Some(Self::relative(Some(&self.root), &path));
            }
        }
        let there = !reference.hint.is_empty()
            && engine_fs::virtual_fs::is_file(&self.root.join(&reference.hint));
        there.then(|| reference.hint.clone())
    }

    fn text(&self, path: &str) -> Option<String> {
        engine_fs::virtual_fs::read_to_string(&self.root.join(path)).ok()
    }
}

/// Files with others, as they are being edited, in front of them.
pub struct Edited<'a> {
    pub files: &'a dyn Files,
    /// Project-relative path and text.
    pub texts: &'a [(String, String)],
}

impl Files for Edited<'_> {
    fn path(&self, reference: &Reference) -> Option<String> {
        self.files.path(reference).or_else(|| {
            let mut edited = self.texts.iter().map(|(path, _)| path);
            edited.find(|path| **path == reference.hint).cloned()
        })
    }

    fn text(&self, path: &str) -> Option<String> {
        let edited = self.texts.iter().find(|(name, _)| name == path);
        edited
            .map(|(_, text)| text.clone())
            .or_else(|| self.files.text(path))
    }
}

/// The plugin's own example car, for a project without a vehicle.
pub struct Example;

pub const EXAMPLE: &str = "examples/vehicles/hatchback.vehicle";

const EXAMPLE_FILES: [(&str, &str); 3] = [
    (
        EXAMPLE,
        include_str!("../../../examples_assets/examples/vehicles/hatchback.vehicle"),
    ),
    (
        "examples/wheels/road16.vwheel",
        include_str!("../../../examples_assets/examples/wheels/road16.vwheel"),
    ),
    (
        "examples/engines/small_petrol.vengine",
        include_str!("../../../examples_assets/examples/engines/small_petrol.vengine"),
    ),
];

impl Files for Example {
    fn path(&self, reference: &Reference) -> Option<String> {
        self.text(&reference.hint).map(|_| reference.hint.clone())
    }

    fn text(&self, path: &str) -> Option<String> {
        let found = EXAMPLE_FILES.iter().find(|(name, _)| *name == path);
        found.map(|(_, text)| (*text).to_owned())
    }
}

/// Looks at the project now and whenever one of the files it is about changes,
/// each time in an editor task. `own` is the file being edited: its editor
/// knows it better. Ends when the returned task is dropped.
pub fn follow<V: 'static>(
    root: PathBuf,
    own: PathBuf,
    cx: &mut Context<V>,
    apply: fn(&mut V, Arc<Project>, &mut Context<V>),
) -> Task<()> {
    let mut events = engine_fs::subscribe();
    cx.spawn(async move |view, cx| {
        loop {
            let root = root.clone();
            let look = view.update(cx, |_, cx| {
                cx.in_task(
                    TaskDescription::new(
                        t!("Vehicles.Task.Project").to_string(),
                        "vehicles.editor",
                        TaskDuration::Short,
                    ),
                    move |_| Arc::new(Project::read(&root)),
                    apply,
                )
            });
            let Ok(look) = look else { return };
            look.await;
            loop {
                let changed = match events.recv().await {
                    Ok(event) => Project::is_about(&event.path) && event.path != own,
                    // Too many at once to have kept them.
                    Err(error) if !error.to_string().contains("closed") => true,
                    Err(_) => return,
                };
                if view.upgrade().is_none() {
                    return;
                }
                if !changed {
                    continue;
                }
                // A checkout or an import is one change.
                cx.background_executor().timer(SETTLE).await;
                while events.try_recv().is_ok() {}
                break;
            }
        }
    })
}
