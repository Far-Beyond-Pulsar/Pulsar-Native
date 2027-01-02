//! The registered file types, and creating a new file of one.
//!
//! The chat's `query_available_file_types` and `create_file_of_type` and the
//! editor's MCP tools of the same names run this code. Each passes the root the
//! new file must stay in: the chat its workspace, the MCP server the open project.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context as _};
use engine_fs::virtual_fs;
use plugin_editor_api::{strip_verbatim, FileTypeDefinition};
use serde_json::{json, Value};

use crate::workspace_paths::resolve_workspace_path_soft;

/// Every file type the installed plugins and editors registered.
pub fn available() -> anyhow::Result<Value> {
    let manager =
        plugin_manager::global().ok_or_else(|| anyhow!("Global plugin manager not available"))?;
    let mut file_types: Vec<FileTypeDefinition> = manager
        .read()
        .file_type_registry()
        .get_all_file_types()
        .into_iter()
        .cloned()
        .collect();
    file_types.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    let file_types: Vec<Value> = file_types.iter().map(describe).collect();
    Ok(json!({
        "count": file_types.len(),
        "file_types": file_types,
    }))
}

fn describe(file_type: &FileTypeDefinition) -> Value {
    json!({
        "id": file_type.id.to_string(),
        "extension": file_type.extension,
        "display_name": file_type.display_name,
        "structure": format!("{:?}", file_type.structure),
        "creatable": file_type.is_creatable(),
    })
}

/// Create a file, or a folder-based asset, of the type `file_type_id` inside
/// `root`, as the file manager's New menu does. It takes a free name and never
/// replaces a file.
pub fn create(
    root: &Path,
    file_type_id: &str,
    folder: Option<&str>,
    name: Option<&str>,
) -> anyhow::Result<Value> {
    let manager =
        plugin_manager::global().ok_or_else(|| anyhow!("Global plugin manager not available"))?;
    // Cloned, so that the manager is not locked while the disk is written.
    let definition = manager
        .read()
        .file_type_registry()
        .get_all_file_types()
        .into_iter()
        .find(|file_type| file_type.id.as_str() == file_type_id)
        .cloned()
        .ok_or_else(|| {
            anyhow!("Unknown file type '{file_type_id}'. Use query_available_file_types for the registered ids.")
        })?;
    create_of(definition, root, folder, name)
}

fn create_of(
    definition: FileTypeDefinition,
    root: &Path,
    folder: Option<&str>,
    name: Option<&str>,
) -> anyhow::Result<Value> {
    if let Some(name) = name {
        check_name(name)?;
    }
    let selected = match folder {
        Some(folder) => resolve_workspace_path_soft(root, folder)?,
        None => root.to_path_buf(),
    };
    let target = definition
        .creation_folder(Some(root), Some(&selected))
        .map_err(|error| anyhow!(error))?;
    let target = strip_verbatim(inside(root, &target)?);

    let file_type_id = definition.id.to_string();
    let (into, name) = (target.clone(), name.map(str::to_owned));
    // On the writer thread, where the file manager makes its files too: two
    // creations at once would both find the same name free.
    let created =
        editor_task_queue::writes::write_to(vec![target.clone()], "Create asset", move || {
            // A folder that cannot be asked would make every name look free.
            virtual_fs::exists(&into).map_err(|error| error.to_string())?;
            definition.create_asset(&into, name.as_deref(), |_| false)
        });
    let created = futures::executor::block_on(created)
        .map_err(|_| anyhow!("creating the file failed; see the engine log"))?
        .map_err(|error| anyhow!(error))?;

    Ok(json!({
        "ok": true,
        "file_type_id": file_type_id,
        "file_path": created.display().to_string(),
        "folder": target.display().to_string(),
        "created": true,
    }))
}

/// A name must be one plain part of a path. A colon would name a drive
/// (`C:x`, which replaces the folder it is joined to) or a hidden stream of
/// another file on Windows.
fn check_name(name: &str) -> anyhow::Result<()> {
    let refused = |c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c);
    if name.trim().is_empty() || name.contains(refused) || name == "." || name == ".." {
        return Err(anyhow!(
            "create_file_of_type.name must be a plain file name without a path or extension"
        ));
    }
    Ok(())
}

/// `folder`, refused when it is outside `root`. A folder that is not there yet
/// is judged by the nearest one above it that is, so that a link inside the
/// project does not lead out of it.
fn inside(root: &Path, folder: &Path) -> anyhow::Result<PathBuf> {
    let folder = resolve_workspace_path_soft(root, &folder.display().to_string())?;
    let real_root = virtual_fs::canonicalize(root)
        .with_context(|| format!("Workspace root missing: {}", root.display()))?;
    let real = folder
        .ancestors()
        .find_map(|above| virtual_fs::canonicalize(above).ok());
    match real {
        Some(real) if real.starts_with(&real_root) => Ok(folder),
        _ => Err(anyhow!("Path escapes workspace root")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_editor_api::{folder_file_type, standalone_file_type, ui::IconName, PathTemplate};

    fn note() -> FileTypeDefinition {
        standalone_file_type(
            "note",
            "note",
            "Note",
            IconName::Folder,
            Default::default(),
            json!({ "text": "" }),
        )
    }

    fn path_of(created: &Value) -> PathBuf {
        PathBuf::from(created["file_path"].as_str().unwrap())
    }

    #[test]
    fn a_taken_name_is_numbered_and_the_file_is_kept() {
        let project = tempfile::tempdir().unwrap();
        let first = path_of(&create_of(note(), project.path(), Some("a/b"), Some("Plan")).unwrap());
        assert!(first.ends_with("a/b/Plan.note"), "{first:?}");
        std::fs::write(&first, "mine").unwrap();

        let second =
            path_of(&create_of(note(), project.path(), Some("a/b"), Some("Plan")).unwrap());
        assert!(second.ends_with("a/b/Plan_1.note"), "{second:?}");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "mine");
    }

    #[test]
    fn creations_at_once_each_get_a_file() {
        let project = tempfile::tempdir().unwrap();
        let paths: std::collections::BTreeSet<PathBuf> = std::thread::scope(|scope| {
            #[expect(
                clippy::needless_collect,
                reason = "every call starts before the first is waited for"
            )]
            let calls: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| create_of(note(), project.path(), None, None).unwrap()))
                .collect();
            calls
                .into_iter()
                .map(|call| path_of(&call.join().unwrap()))
                .collect()
        });
        assert_eq!(paths.len(), 8);
        assert!(paths.iter().all(|path| path.is_file()));
    }

    #[test]
    fn a_folder_type_gets_its_marker_and_template() {
        let project = tempfile::tempdir().unwrap();
        let kit = folder_file_type(
            "kit",
            "kit",
            "Kit",
            IconName::Folder,
            Default::default(),
            "kit.json",
            vec![PathTemplate::Folder {
                path: "parts".into(),
            }],
            json!({}),
        );
        let made = path_of(&create_of(kit, project.path(), None, None).unwrap());
        assert!(made.ends_with("NewKit.kit"), "{made:?}");
        assert!(made.join("kit.json").is_file());
        assert!(made.join("parts").is_dir());
    }

    #[test]
    fn nothing_is_made_outside_the_root() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("project");
        let outside = parent.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let absolute = outside.display().to_string();
        for folder in ["..", "../outside", "a/../../outside", absolute.as_str()] {
            assert!(
                create_of(note(), &root, Some(folder), None).is_err(),
                "{folder}"
            );
        }
        for name in ["", " ", ".", "..", "../x", r"..\x", "C:x", "a:b", "a\nb"] {
            assert!(
                create_of(note(), &root, None, Some(name)).is_err(),
                "{name:?}"
            );
        }
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn a_link_in_the_project_does_not_lead_out_of_it() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("project");
        let outside = parent.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let link = root.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        // A junction, which needs no special right.
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap()
            .status
            .success());

        for folder in ["link", "link/new/deeper"] {
            assert!(
                create_of(note(), &root, Some(folder), None).is_err(),
                "{folder}"
            );
        }
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn a_type_that_is_only_imported_is_refused_and_says_so() {
        let project = tempfile::tempdir().unwrap();
        let mut picture = note();
        picture.default_content = json!("");
        assert_eq!(describe(&picture)["creatable"], false);
        assert_eq!(describe(&note())["creatable"], true);
        assert!(create_of(picture, project.path(), None, None).is_err());
        assert_eq!(std::fs::read_dir(project.path()).unwrap().count(), 0);
    }
}
