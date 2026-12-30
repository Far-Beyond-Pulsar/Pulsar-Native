//! One file to many and back.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde_json::{Map, Value};

use crate::object::{file_of, is_unique_id, object_files};
use crate::{
    is_split, is_split_now, is_split_text, journal, lock, objects_beside, objects_folder, one_file,
    FileVersion, Heads, Problem, SplitLevel,
};

/// What [`split_into_regions`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Converted {
    /// How many objects the level has.
    pub objects: usize,
    /// The ids that changed, and what they are now: for saved games and
    /// whatever else names an object of the level.
    pub ids: HashMap<String, String>,
}

/// An id no one else gives an object.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// What the object `id` of a level is called from now on. The same wherever it
/// is worked out, so that two branches that split the same level have the same
/// objects.
pub(crate) fn unique_id(level: &str, id: &str) -> String {
    let hash = crate::hash_of(format!("{level}\n{id}").as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string()
}

/// Write the level `path`, which is one file, as many. `name` is what the
/// project calls it (`scene/city.level`).
///
/// Every id that is not unique by itself is replaced, with all that names it.
/// An id is a text like any other, so a text that is the same as an id by
/// chance is replaced too. `heads` is given the level with its new ids.
///
/// After an error the level is one file as before. What was written of its new
/// files is deleted then, as far as that works. It is an error when the file
/// changes meanwhile: what another window saved would be lost.
pub fn split_into_regions(
    path: &Path,
    name: &str,
    heads: impl FnOnce(&Value) -> Heads<'_>,
) -> Result<Converted> {
    let before = virtual_fs::read_file(path)?;
    let mut level: Value = serde_json::from_slice(&before)?;
    anyhow::ensure!(!is_split(&level), "the level is split already");
    ensure_no_objects(path)?;
    for problem in one_file::put_right(&before, &mut level) {
        tracing::warn!(level = %path.display(), "{problem}");
    }
    let bindings = level.get("blueprint_bindings").and_then(Value::as_object);
    anyhow::ensure!(
        bindings.is_none_or(Map::is_empty),
        "the level has classes in an old form: open it in the editor and save it first"
    );
    let converted = make_split(&mut level, name)?;
    let (mut split, nothing) = (SplitLevel::default(), HashSet::new());
    let texts = split.texts(&level, &nothing, &HashMap::new(), &heads(&level))?;

    let folder = objects_folder(path);
    let _held = journal::begin(path, &folder)?;
    anyhow::ensure!(
        virtual_fs::read_file(path)? == before,
        "another program or window changed the level meanwhile: open it again and split it then"
    );
    // Again: a level that shares the folder may have been split meanwhile.
    ensure_no_objects(path)?;
    if let Err(error) = split.write(path, &folder, texts, &nothing) {
        if let Err(left) = take_back(path, &folder, &level) {
            tracing::warn!(
                "{} is not split, and some of its new files are left: {left:#}",
                path.display()
            );
        }
        return Err(error);
    }
    Ok(converted)
}

/// Delete what an attempt to split the level `path` into the objects of `level`
/// wrote before it failed. The header is written last, so nothing of it counts
/// while the level is one file. Whatever else is in the folder stays. For who holds
/// the lock since before that attempt: else the files may be another window's.
fn take_back(path: &Path, folder: &Path, level: &Value) -> Result<()> {
    // Only its journal could not be deleted.
    if is_split_now(path)? {
        return Ok(());
    }
    // First: with the journal the next reader would write the rest.
    journal::discard(folder)?;
    let objects = level["objects"].as_array().map_or(&[][..], Vec::as_slice);
    let ids = objects.par_iter().filter_map(|it| it["id"].as_str());
    ids.try_for_each(|id| {
        let file = folder.join(file_of(id));
        if virtual_fs::is_file(&file) {
            virtual_fs::delete_path(&file)?;
        }
        Ok(())
    })
}

/// Give `level`, which is in no file yet, the ids and the setting of a split
/// one: it is saved as one. No other level gets the same ids.
pub fn make_new_split(level: &mut Value) -> Result<Converted> {
    make_split(level, &new_id())
}

fn make_split(level: &mut Value, name: &str) -> Result<Converted> {
    let mut converted = Converted::default();
    let objects = level.get("objects").and_then(Value::as_array);
    for object in objects.into_iter().flatten() {
        let id = object.get("id").and_then(Value::as_str);
        let id = id.context("an object has no id")?;
        converted.objects += 1;
        if !is_unique_id(id) {
            converted.ids.insert(id.to_owned(), unique_id(name, id));
        }
    }
    rename_ids(level, &converted.ids);
    if let Some(settings) = level
        .get_mut("world_settings")
        .and_then(Value::as_object_mut)
    {
        settings.insert("split_into_regions".into(), true.into());
    } else if let Some(level) = level.as_object_mut() {
        let settings = serde_json::json!({ "split_into_regions": true });
        level.insert("world_settings".into(), settings);
    }
    Ok(converted)
}

/// Replace every text in `level` that is one of `ids`, but for the names
/// objects are shown with.
fn rename_ids(level: &mut Value, ids: &HashMap<String, String>) {
    let Some(level) = level.as_object_mut() else {
        return;
    };
    for (section, value) in level {
        match (section.as_str(), value) {
            ("objects", Value::Array(objects)) => {
                for object in objects.iter_mut().filter_map(Value::as_object_mut) {
                    for (key, value) in object {
                        if key != "name" && key != "scene_path" && key != "object_type" {
                            rename(value, ids);
                        }
                    }
                }
            }
            ("components", Value::Object(of)) => {
                let entries = std::mem::take(of).into_iter();
                let renamed = entries.map(|(id, mut value)| {
                    rename(&mut value, ids);
                    (ids.get(&id).cloned().unwrap_or(id), value)
                });
                *of = renamed.collect::<Map<_, _>>();
            }
            ("version" | "metadata", _) => {}
            (_, value) => rename(value, ids),
        }
    }
}

fn rename(value: &mut Value, ids: &HashMap<String, String>) {
    match value {
        Value::String(text) => {
            if let Some(id) = ids.get(text.as_str()) {
                text.clone_from(id);
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|value| rename(value, ids)),
        // What kind of thing it is, is not what it names.
        Value::Object(map) => map
            .iter_mut()
            .filter(|(key, _)| *key != "class_name")
            .for_each(|(_, value)| rename(value, ids)),
        _ => {}
    }
}

/// An error when the folder for the objects of `path`, which is not split, has
/// some: another level left them there, or shares the folder
/// ([`objects_folder`]). They would be in this level too once it is split. A
/// journal counts as objects, but for the ones that are kept; an empty folder is
/// in nobody's way.
pub fn ensure_no_objects(path: &Path) -> Result<()> {
    let folder = objects_folder(path);
    anyhow::ensure!(
        !journal::is_there(&folder) && object_files(&folder)?.is_empty(),
        "{} has objects that do not belong to this level: move or delete it first",
        folder.display()
    );
    Ok(())
}

/// Delete `folder` with the objects of a level. What saves that were not finished
/// were to write stays ([`crate::unfinished_saves`]): the person has it nowhere
/// else.
fn delete_objects(folder: &Path) -> Result<()> {
    if journal::kept_in(folder).is_empty() {
        return virtual_fs::delete_path(folder);
    }
    for part in virtual_fs::list_dir(folder)? {
        if part.is_dir {
            virtual_fs::delete_path(&folder.join(part.name))?;
        }
    }
    Ok(())
}

/// Write `text`, a level in one file, to `path`. When a split level was there,
/// its objects are deleted: a level that is split there later would have them.
/// For a level that replaces another one; [`save_one_file`] for one that is saved
/// where it is.
///
/// It waits while others write that level. Once the file is written the level
/// is in it, so objects that cannot be deleted are left and logged.
pub fn write_one_file(path: &Path, text: &[u8]) -> Result<FileVersion> {
    let _held = lock::hold(&objects_folder(path))?;
    match objects_beside(path) {
        Some(folder) => write_and_delete(path, &folder, text)?,
        None => virtual_fs::write_file_atomically(path, text)?,
    }
    Ok(FileVersion::of(text))
}

/// What [`save_one_file`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedOneFile {
    /// The file is this now.
    Saved(FileVersion),
    /// Nothing was written: the level is split by now, and its files may have newer
    /// edits.
    Split,
    /// Nothing was written: another program changed the file, which is this now.
    Changed(FileVersion),
}

/// Write `text` to `path`, the level in one file that it is a newer version of.
/// `known` is what the file held then; with `None` it is not compared. It waits while
/// others write the level.
pub fn save_one_file(
    path: &Path,
    text: &[u8],
    known: Option<&FileVersion>,
) -> Result<SavedOneFile> {
    // This finishes a split that another window left when it ended.
    let _held = journal::begin(path, &objects_folder(path))?;
    // Somebody may have deleted the file: it is written again.
    if virtual_fs::exists(path)? {
        let there = virtual_fs::read_file(path)?;
        if std::str::from_utf8(&there).is_ok_and(is_split_text) {
            return Ok(SavedOneFile::Split);
        }
        let there = FileVersion::of(&there);
        if known.is_some_and(|known| *known != there) {
            return Ok(SavedOneFile::Changed(there));
        }
    }
    virtual_fs::write_file_atomically(path, text)?;
    Ok(SavedOneFile::Saved(FileVersion::of(text)))
}

/// [`write_one_file`] over a split level, for who holds its lock.
fn write_and_delete(path: &Path, folder: &Path, text: &[u8]) -> Result<()> {
    virtual_fs::write_file_atomically(path, text)?;
    // Not before the level is whole without them.
    if let Err(error) = delete_objects(folder) {
        tracing::warn!(
            "{} is one file, but {} cannot be deleted: {error:#}",
            path.display(),
            folder.display()
        );
    }
    Ok(())
}

/// Write the split level `path` as one file ([`write_one_file`]). It is refused
/// while something is wrong with its files, which would be lost. It waits while
/// others write the level.
pub fn convert_to_one_file(path: &Path) -> Result<Vec<Problem>> {
    let folder = objects_folder(path);
    // From the first read to the last delete: what another window saves in
    // between would be in neither form.
    let _held = journal::begin(path, &folder)?;
    let mut read = crate::read_files(path)?;
    anyhow::ensure!(read.split.is_some(), "the level is one file already");
    if !read.problems.is_empty() {
        return Ok(read.problems);
    }
    let settings = read.level.get_mut("world_settings");
    if let Some(settings) = settings.and_then(Value::as_object_mut) {
        settings.remove("split_into_regions");
    }
    write_and_delete(path, &folder, &crate::text(&read.level)?)?;
    Ok(Vec::new())
}
