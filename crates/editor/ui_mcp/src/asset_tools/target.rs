//! Which file a call is about: one of a registered type, inside the project.

use std::path::{Component, Path, PathBuf};

use plugin_editor_api::{AssetFile, AssetFormat, DocumentId, FsContext};

pub(super) fn no_such_type(wanted: &str, formats: &[&'static AssetFormat]) -> String {
    let known: Vec<_> = formats.iter().map(|format| format.extension).collect();
    format!(
        "`{wanted}` is no asset type that can be read or written here. The types are: {}.",
        known.join(", ")
    )
}

/// The format of the file called `name`: the longest extension that fits.
fn format_of(name: &str, formats: &[&'static AssetFormat]) -> Option<&'static AssetFormat> {
    let name = name.to_lowercase();
    let fits = |format: &&&AssetFormat| {
        let stem = name.strip_suffix(&format.extension.to_lowercase());
        stem.is_some_and(|stem| stem.len() > 1 && stem.ends_with('.'))
    };
    let fitting = formats.iter().filter(fits);
    fitting.max_by_key(|format| format.extension.len()).copied()
}

/// `given` from the project's folder, when it is spelled as a path inside it.
fn relative(root: &Path, given: &str) -> Option<PathBuf> {
    let path = Path::new(given);
    let inside = if path.has_root() || path.is_absolute() {
        let root = DocumentId::for_path(root);
        let full = DocumentId::for_path(path);
        let folder = format!("{}/", root.as_str().trim_end_matches('/'));
        let rest = full.as_str().strip_prefix(&folder)?;
        // As spelled: the id has one case on Windows.
        let parts: Vec<_> = path.components().collect();
        let own = Path::new(rest).components().count();
        parts[parts.len().checked_sub(own)?..].iter().collect()
    } else {
        PathBuf::from(given.replace('\\', "/"))
    };
    // A colon names a drive, or a hidden stream of another file.
    let plain = inside.components().all(|part| match part {
        Component::Normal(name) => !name.to_string_lossy().contains(':'),
        Component::CurDir => true,
        _ => false,
    });
    plain.then_some(inside)
}

/// Whether `path`, spelled as one inside the project, is there with links followed.
fn stays_inside(root: &Path, path: &Path) -> bool {
    // A plugin's folder is no place on disk, so no link leads out of it.
    engine_fs::virtual_fs::is_mounted(path)
        || FsContext::unrestricted(root.to_path_buf()).is_allowed(path)
}

/// The place of a file called `name` beside `file`.
pub(super) fn beside(file: &AssetFile, name: &str) -> Result<PathBuf, String> {
    let mut parts = Path::new(name).components();
    let plain = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(part)), None) if part == name
    );
    let path = file.path.with_file_name(name);
    let is_other = DocumentId::for_path(&path) != DocumentId::for_path(&file.path);
    if !plain || name.contains([':', '\\']) || !is_other || !stays_inside(&file.project, &path) {
        return Err(format!(
            "`{name}` cannot be written beside {}.",
            file.relative
        ));
    }
    Ok(path)
}

/// The file that `given` names, and its format.
pub(super) fn find(
    root: &Path,
    formats: &[&'static AssetFormat],
    given: &str,
) -> Result<(&'static AssetFormat, AssetFile), String> {
    let outside = || format!("`{given}` is not a path inside the project.");
    let inside = relative(root, given).ok_or_else(outside)?;
    let inside: PathBuf = inside
        .components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .collect();
    let name = inside.file_name().ok_or_else(outside)?;
    let format =
        format_of(&name.to_string_lossy(), formats).ok_or_else(|| no_such_type(given, formats))?;
    let path = root.join(&inside);
    if !stays_inside(root, &path) {
        return Err(format!("`{given}` leads out of the project."));
    }
    let file = AssetFile {
        project: root.to_path_buf(),
        path,
        relative: inside.to_string_lossy().replace('\\', "/"),
    };
    Ok((format, file))
}
