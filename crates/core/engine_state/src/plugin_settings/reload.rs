//! Keep the open project's plugin overrides in step with external saves.

use super::*;
use engine_fs::watchers::{watch_file, FileWatch};

type Overrides = BTreeMap<String, ConfigValue>;
type LoadedLayer = (Overrides, toml::Table);

// The index watches the canonical project directory. The settings directory
// and file can both be absent when a project is opened for the first time.
pub(super) fn watch_root(project: &Path) -> PathBuf {
    let path = engine_fs::virtual_fs::canonicalize(project).unwrap_or_else(|_| project.to_owned());
    project_root_of(&path)
}

pub(super) fn watch(root: &Path, watched: &Path, owner: &str) -> FileWatch {
    let root = root.to_owned();
    let owner = owner.to_owned();
    watch_file(layer_file(watched, &owner), move || {
        if let Err(error) = reload(&root, &owner) {
            tracing::warn!("keeping previous plugin settings for {owner}: {error:#}");
        }
    })
}

/// Keep startup tolerant of old project files. For a live replacement every
/// known key must pass the schema before any value or listener changes.
pub(super) fn typed_layer(root: &Path, owner: &str) -> LoadedLayer {
    read_layer(root, owner, false).unwrap_or_else(|error| {
        tracing::error!("plugin settings `{owner}`: {error:#}");
        (Overrides::new(), toml::Table::new())
    })
}

fn read_layer(root: &Path, owner: &str, validate: bool) -> anyhow::Result<LoadedLayer> {
    let handle = global_config()
        .owner_handle(NS, owner)
        .context("plugin settings no longer registered")?;
    let settings = handle.list_settings();
    let mut layer = Overrides::new();
    let mut kept = toml::Table::new();
    for (key, raw) in read_table(root, owner)? {
        let Some(info) = settings
            .iter()
            .find(|info| info.key == key && !info.read_only)
        else {
            kept.insert(key, raw);
            continue;
        };
        let Some(value) = crate::settings::toml_to_config_value(&raw, &info.default_value) else {
            anyhow::ensure!(!validate, "wrong type for setting {key}");
            kept.insert(key, raw);
            continue;
        };
        if validate {
            handle.validate(&key, &value)?;
        }
        layer.insert(key, value);
    }
    Ok((layer, kept))
}

fn reload(root: &Path, owner: &str) -> anyhow::Result<()> {
    // Do disk I/O on the watcher worker, outside the lock. If the project
    // switched or an editor changed this group meanwhile, its values win.
    let current = |state: &State| {
        state.project_root.as_deref() == Some(root) && !state.dirty.iter().any(|id| id == owner)
    };
    let (before, before_raw) = {
        let state = STATE.lock();
        if !current(&state) {
            return Ok(());
        }
        (
            state.project.get(owner).cloned().unwrap_or_default(),
            state.raw.get(owner).cloned().unwrap_or_default(),
        )
    };
    let (layer, raw) = read_layer(root, owner, true)?;
    if layer == before && raw == before_raw {
        return Ok(());
    }
    let mut state = STATE.lock();
    if !current(&state)
        || state.project.get(owner).cloned().unwrap_or_default() != before
        || state.raw.get(owner).cloned().unwrap_or_default() != before_raw
    {
        return Ok(());
    }
    if layer.is_empty() {
        state.project.remove(owner);
    } else {
        state.project.insert(owner.to_owned(), layer);
    }
    state.raw.remove(owner);
    if !raw.is_empty() {
        state.raw.insert(owner.to_owned(), raw);
    }
    commit(state, [owner.to_owned()]);
    Ok(())
}

/// Invoked from the existing shared-database test so registration, listeners
/// and the project lifetime are the same as for in-app edits.
#[cfg(test)]
pub(super) fn test_external_edits(
    project: &Path,
    owner: &str,
    heard: &std::sync::atomic::AtomicUsize,
) {
    use std::sync::atomic::Ordering;
    let root = project.join(".pulsar");
    let path = layer_file(&root, owner);
    let level = || {
        global_config()
            .get(NS, owner, "level")
            .unwrap()
            .as_int()
            .unwrap()
    };
    let count = heard.load(Ordering::Relaxed);
    let provider = LocalFsProvider::with_root(root.clone()).unwrap();
    provider
        .write_file_atomically(&path, b"level = 7\n")
        .unwrap();
    reload(&root, owner).unwrap();
    reload(&root, owner).unwrap();
    assert_eq!(level(), 7);
    assert!(is_overridden(owner, "level"));
    assert!(!is_overridden(owner, "name"), "absent keys reset");
    assert_eq!(heard.load(Ordering::Relaxed), count + 1);
    for invalid in ["level =", "level = 'bad'", "name = 'other'\nlevel = 99"] {
        provider.write_file(&path, invalid.as_bytes()).unwrap();
        assert!(reload(&root, owner).is_err());
        assert_eq!(level(), 7);
        assert!(!is_overridden(owner, "name"));
    }
    provider.delete_path(&path).unwrap();
    reload(&project.join("previous"), owner).unwrap();
    assert_eq!(level(), 7, "stale project notifications are ignored");
    reload(&root, owner).unwrap();
    assert_eq!(level(), 1, "deleting the file restores defaults");
    set(owner, "level", ConfigValue::Int(3)).unwrap();
    reload(&root, owner).unwrap();
    assert_eq!(level(), 3, "an unsaved edit wins");
    save().unwrap();
    reload(&root, owner).unwrap();
    assert_eq!(heard.load(Ordering::Relaxed), count + 3, "no echo on save");

    // Whichever key changes first, an editor callback resets the other
    // before its disk value can be published. A stale plan would set both.
    reset(owner, "level");
    save().unwrap();
    let handle = global_config().owner_handle(NS, owner).unwrap();
    let _listener = handle.on_any_change(|event| {
        let other = if event.key == "level" {
            "name"
        } else {
            "level"
        };
        reset(&event.owner_path(), other);
    });
    provider
        .write_file(&path, b"level = 8\nname = 'disk'\n")
        .unwrap();
    reload(&root, owner).unwrap();
    let kept_level = is_overridden(owner, "level");
    assert_ne!(kept_level, is_overridden(owner, "name"));
    assert_eq!(level(), if kept_level { 8 } else { 1 });
    let name = if kept_level { "base" } else { "disk" };
    assert_eq!(
        handle.get("name").unwrap(),
        ConfigValue::String(name.into())
    );

    drop(_listener);
    save().unwrap();
    provider.write_file(&path, b"spacing = 4\n").unwrap();
    reload(&root, owner).unwrap();
    assert_eq!(
        STATE.lock().raw.get(owner).unwrap()["spacing"].as_integer(),
        Some(4)
    );
    provider.write_file(&path, b"spacing = 6\n").unwrap();
    reload(&root, owner).unwrap();
    assert_eq!(
        STATE.lock().raw.get(owner).unwrap()["spacing"].as_integer(),
        Some(6)
    );
    set(owner, "level", ConfigValue::Int(3)).unwrap();
    provider.write_file(&path, b"spacing = 7\n").unwrap();
    reload(&root, owner).unwrap();
    assert_eq!(
        STATE.lock().raw.get(owner).unwrap()["spacing"].as_integer(),
        Some(6),
        "an unsaved edit wins"
    );
    assert_eq!(level(), 3);
    save().unwrap();
    let saved: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["spacing"].as_integer(), Some(6));
}
