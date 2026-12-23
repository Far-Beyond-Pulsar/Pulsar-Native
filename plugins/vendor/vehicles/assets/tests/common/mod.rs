#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use vehicles_assets::{Document, EngineFile, Files, Reference, VehicleFile, WheelFile};

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../examples_assets")
}

/// The project-relative paths of the examples with `extension`, sorted.
pub fn examples(extension: &str) -> Vec<String> {
    let mut found = Vec::new();
    for folder in ["wheels", "engines", "vehicles"] {
        for entry in std::fs::read_dir(root().join("examples").join(folder)).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(&format!(".{extension}")) {
                found.push(format!("examples/{folder}/{name}"));
            }
        }
    }
    found.sort();
    found
}

pub fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path))
        .unwrap()
        .replace("\r\n", "\n")
}

/// The example project, with files a test changes in front of it.
#[derive(Default)]
pub struct Project(pub BTreeMap<String, String>);

impl Project {
    pub fn with(mut self, path: &str, file: &impl Document) -> Self {
        self.0.insert(path.into(), file.save());
        self
    }
}

impl Files for Project {
    fn path(&self, reference: &Reference) -> Option<String> {
        let path = reference.hint.clone();
        (self.0.contains_key(&path) || root().join(&path).is_file()).then_some(path)
    }

    fn text(&self, path: &str) -> Option<String> {
        self.0
            .get(path)
            .cloned()
            .or_else(|| std::fs::read_to_string(root().join(path)).ok())
    }
}

pub const HATCH: &str = "examples/vehicles/hatchback.vehicle";
pub const ROAD: &str = "examples/wheels/road16.vwheel";
pub const PETROL: &str = "examples/engines/small_petrol.vengine";

pub fn hatch() -> VehicleFile {
    VehicleFile::load(&read(HATCH)).unwrap()
}

pub fn road() -> WheelFile {
    WheelFile::load(&read(ROAD)).unwrap()
}

pub fn petrol() -> EngineFile {
    EngineFile::load(&read(PETROL)).unwrap()
}
