//! Which file a path of a Blueprint is: one in the folder the game has for its
//! files, or none.
//!
//! A path is refused by its words before the disk is asked, so a path to
//! another computer or a device is never opened. Then every part of it that is
//! there is looked at: none may be a link, which could lead anywhere.

use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

use engine_fs::virtual_fs;

/// The folder of the game that runs.
static FOLDER: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Names that Windows takes for devices, with any extension.
const DEVICES: [&str; 6] = ["con", "prn", "aux", "nul", "conin$", "conout$"];

/// The files of the game that runs now are in `folder`, which is made with the
/// first file. The host sets it before a script runs.
pub fn set_files_folder(folder: PathBuf) {
    *FOLDER.write().unwrap_or_else(|p| p.into_inner()) = Some(folder);
}

fn folder() -> Result<PathBuf, String> {
    let folder = FOLDER.read().unwrap_or_else(|p| p.into_inner()).clone();
    folder.ok_or_else(|| "This program has no folder for the files of a game".into())
}

/// Where `path` is, which may be the folder itself.
fn resolve(path: &str) -> Result<PathBuf, String> {
    let folder = folder()?;
    // `Path Absolute` gives such a path.
    let rel = Path::new(path);
    let rel = rel.strip_prefix(&folder).unwrap_or(rel);
    let outside = || format!("`{path}` is outside the folder of the game's files");
    let mut parts: Vec<&str> = Vec::new();
    for part in rel.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop().ok_or_else(outside)?;
            }
            Component::Normal(name) => {
                let name = name.to_str().filter(|name| is_name(name));
                parts.push(name.ok_or_else(|| {
                    format!("`{path}` has a name that not every computer allows for a file")
                })?);
            }
            Component::RootDir | Component::Prefix(_) => return Err(outside()),
        }
    }
    let mut place = folder;
    for part in parts {
        place.push(part);
        if virtual_fs::is_symlink(&place).unwrap_or(false) {
            return Err(outside());
        }
    }
    Ok(place)
}

/// Whether a file may have this name on every system a game runs on.
fn is_name(name: &str) -> bool {
    let odd = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_lowercase();
    let port = stem.strip_prefix("com").or(stem.strip_prefix("lpt"));
    let is_port =
        port.is_some_and(|port| port.chars().count() == 1 && "123456789¹²³".contains(port));
    !name.contains(odd) && !name.ends_with(['.', ' ']) && !DEVICES.contains(&&*stem) && !is_port
}

/// The file or folder `path`, which is there.
pub(super) fn existing(path: &str) -> Result<PathBuf, String> {
    let place = resolve(path)?;
    match virtual_fs::exists(&place) {
        Ok(true) => Ok(place),
        // Before the first file there is no folder, which is as an empty one.
        Ok(false) if folder().is_ok_and(|folder| folder == place) => {
            let made = virtual_fs::create_dir_all(&place);
            made.map_err(|error| format!("Cannot make the folder of the game's files: {error}"))?;
            Ok(place)
        }
        Ok(false) => Err(format!(
            "There is no `{path}` in the folder of the game's files"
        )),
        Err(error) => Err(format!("Cannot look for `{path}`: {error}")),
    }
}

/// `path`, which is there and not the folder itself.
pub(super) fn inside(path: &str) -> Result<PathBuf, String> {
    let place = existing(path)?;
    if folder()? == place {
        return Err("This is the folder of all the game's files".into());
    }
    Ok(place)
}

/// Where to write `path`, whose folder is made if it is not there.
pub(super) fn writable(path: &str) -> Result<PathBuf, String> {
    let place = resolve(path)?;
    let above = place
        .parent()
        .filter(|_| folder().is_ok_and(|f| f != place));
    if let Some(above) = above {
        virtual_fs::create_dir_all(above)
            .map_err(|error| format!("Cannot make the folder for `{path}`: {error}"))?;
    }
    Ok(place)
}

/// `place` as the nodes take it on every system.
pub(super) fn shown(place: &Path) -> String {
    let folder = folder().unwrap_or_default();
    let rel = place.strip_prefix(folder).unwrap_or(place);
    let parts = rel.iter().map(|part| part.to_string_lossy());
    parts.collect::<Vec<_>>().join("/")
}
