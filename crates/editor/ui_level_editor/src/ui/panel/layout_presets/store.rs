//! The named panel layouts a person saved: one file in the editor's
//! configuration folder, shared by every project.
//!
//! The list in memory is what the menus show. A change reads the file again,
//! writes it and then replaces the list, so it keeps what another editor
//! process saved meanwhile.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use ui::dock::DockState;

/// The most layouts kept, so the file and the menu stay small.
pub(crate) const MAX_LAYOUTS: usize = 32;
/// The longest name, in characters.
pub(crate) const MAX_NAME: usize = 40;

/// One saved arrangement of the level editor's panel column.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct SavedLayout {
    pub name: String,
    /// The right dock: its width, whether it is open, and its panels.
    pub right: DockState,
}

#[derive(Default, Serialize, Deserialize)]
struct LayoutFile {
    #[serde(default)]
    layouts: Vec<SavedLayout>,
}

static LAYOUTS: parking_lot::RwLock<Vec<SavedLayout>> = parking_lot::RwLock::new(Vec::new());
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// One read-change-write of the file at a time.
static WRITING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn file() -> PathBuf {
    pulsar_install_layout::appdata_dir()
        .join("configs")
        .join("level_layouts.json")
}

/// Changes whenever [`names`] may answer differently.
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// The saved layouts' names, in the order they were first saved.
pub(crate) fn names() -> Vec<String> {
    LAYOUTS
        .read()
        .iter()
        .map(|layout| layout.name.clone())
        .collect()
}

pub(crate) fn get(name: &str) -> Option<SavedLayout> {
    LAYOUTS.read().iter().find(|l| l.name == name).cloned()
}

/// A typed name as it is kept: trimmed and no longer than [`MAX_NAME`].
/// `None` if nothing is left.
pub(crate) fn clean_name(typed: &str) -> Option<String> {
    let name: String = typed.trim().chars().take(MAX_NAME).collect();
    let name = name.trim_end().to_string();
    (!name.is_empty()).then_some(name)
}

/// Whether [`MAX_LAYOUTS`] are saved and `name` is not one of them.
pub(crate) fn is_full(name: &str) -> bool {
    let layouts = LAYOUTS.read();
    layouts.len() >= MAX_LAYOUTS && layouts.iter().all(|l| l.name != name)
}

/// The layouts in the file at `path`; none if there is no file. An unreadable
/// file is an error, so that it is never written over.
fn read(path: &Path) -> Result<Vec<SavedLayout>, String> {
    if !engine_fs::virtual_fs::exists(path).map_err(|error| error.to_string())? {
        return Ok(Vec::new());
    }
    let bytes = engine_fs::virtual_fs::read_file(path).map_err(|error| error.to_string())?;
    serde_json::from_slice::<LayoutFile>(&bytes)
        .map(|file| file.layouts)
        .map_err(|error| format!("{} is not a layout file: {error}", path.display()))
}

/// Read the file at `path`, apply `change` and write it back.
fn change_at(
    path: &Path,
    change: impl FnOnce(&mut Vec<SavedLayout>),
) -> Result<Vec<SavedLayout>, String> {
    let mut layouts = read(path)?;
    change(&mut layouts);
    let json = serde_json::to_vec_pretty(&LayoutFile {
        layouts: layouts.clone(),
    })
    .map_err(|error| error.to_string())?;
    engine_fs::virtual_fs::write_file_atomically(path, &json).map_err(|error| error.to_string())?;
    Ok(layouts)
}

fn replace(layouts: Vec<SavedLayout>) {
    *LAYOUTS.write() = layouts;
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Put `layout` in the list, over one of the same name.
fn put(layouts: &mut Vec<SavedLayout>, layout: SavedLayout) {
    match layouts.iter().position(|l| l.name == layout.name) {
        Some(ix) => layouts[ix] = layout,
        None if layouts.len() < MAX_LAYOUTS => layouts.push(layout),
        None => tracing::warn!("{MAX_LAYOUTS} panel layouts are saved already"),
    }
}

fn run(label: &'static str, job: impl FnOnce() -> Result<(), String> + Send + 'static) {
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            label,
            "layout",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            let _one = WRITING.lock();
            job().inspect_err(|error| tracing::warn!("panel layouts: {error}"))
        },
    );
}

/// Read the saved layouts in a task.
pub(crate) fn load() {
    run("Read panel layouts", || {
        replace(read(&file())?);
        Ok(())
    });
}

/// Save `layout` under its name, in a task.
pub(crate) fn save(layout: SavedLayout) {
    run("Save panel layout", || {
        replace(change_at(&file(), |layouts| put(layouts, layout))?);
        Ok(())
    });
}

/// Delete the layout `name`, in a task.
pub(crate) fn delete(name: String) {
    run("Delete panel layout", move || {
        replace(change_at(&file(), |layouts| {
            layouts.retain(|l| l.name != name)
        })?);
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(name: &str, width: f32) -> SavedLayout {
        let right = serde_json::json!({
            "panel": { "panel_name": "TabPanel", "children": [], "info": { "tabs": { "active_index": 0 } } },
            "placement": "right",
            "size": width,
            "open": true,
        });
        SavedLayout {
            name: name.to_string(),
            right: serde_json::from_value(right).expect("a dock state"),
        }
    }

    #[test]
    fn a_layout_is_saved_replaced_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layouts.json");
        change_at(&path, |all| put(all, layout("Wide", 500.0))).unwrap();
        change_at(&path, |all| put(all, layout("Narrow", 240.0))).unwrap();
        change_at(&path, |all| put(all, layout("Wide", 640.0))).unwrap();
        let saved = read(&path).unwrap();
        assert_eq!(saved, [layout("Wide", 640.0), layout("Narrow", 240.0)]);
        change_at(&path, |all| all.retain(|l| l.name != "Wide")).unwrap();
        assert_eq!(read(&path).unwrap(), [layout("Narrow", 240.0)]);
    }

    #[test]
    fn an_unreadable_file_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layouts.json");
        engine_fs::virtual_fs::write_file_atomically(&path, b"not json").unwrap();
        assert!(change_at(&path, |all| put(all, layout("Wide", 500.0))).is_err());
        assert_eq!(
            engine_fs::virtual_fs::read_file(&path).unwrap(),
            b"not json"
        );
    }

    #[test]
    fn no_more_than_the_limit_are_kept() {
        let mut all = Vec::new();
        for n in 0..MAX_LAYOUTS + 3 {
            put(&mut all, layout(&format!("{n}"), 300.0));
        }
        assert_eq!(all.len(), MAX_LAYOUTS);
    }

    #[test]
    fn a_name_is_trimmed_and_cut() {
        assert_eq!(clean_name("  "), None);
        assert_eq!(clean_name(" Lighting "), Some("Lighting".to_string()));
        assert_eq!(
            clean_name(&"é".repeat(60)).unwrap().chars().count(),
            MAX_NAME
        );
    }
}
