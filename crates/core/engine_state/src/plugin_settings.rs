//! Plugin settings: persistence.
//!
//! `pulsar_settings::plugin` registers every enabled plugin's groups in the
//! settings database (namespace `plugin`); this module keeps the values a
//! project overrides on disk. Plugins are project relative, so their settings
//! are project settings: one layer, the open project's
//! `<project>/.pulsar/plugin/<owner>.toml`, over the schema defaults.
//!
//! A file holds only the keys the project overrides. The database holds the
//! effective value (the override, else the default), so
//! `PluginSettingsHandle` listeners fire when the layer changes it.
//!
//! Headless tools (`pulsar package`, CI) read the layer without the editor
//! through [`read_project_layer`].

mod reload;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use engine_fs::{FsProvider as _, LocalFsProvider};
use parking_lot::{Mutex, MutexGuard};
use pulsar_settings::plugin::NS;

use crate::settings::{global_config, ConfigValue, GlobalSettings};
use reload::typed_layer;

type Layer = BTreeMap<String, BTreeMap<String, ConfigValue>>;

#[derive(Default)]
struct State {
    project: Layer,
    /// Raw TOML values `read_layer` skipped, by owner.
    raw: BTreeMap<String, toml::Table>,
    /// `<project>/.pulsar`, while a project is open.
    project_root: Option<PathBuf>,
    /// Owners whose layer changed since the last save.
    dirty: Vec<String>,
    /// Groups whose effective values still need to reach the database.
    pending: BTreeSet<String>,
    watches: Vec<engine_fs::watchers::FileWatch>,
}

static STATE: std::sync::LazyLock<Mutex<State>> =
    std::sync::LazyLock::new(|| Mutex::new(State::default()));

fn layer_file(root: &Path, owner: &str) -> PathBuf {
    let mut path = root.join(NS);
    let segments: Vec<&str> = owner.split('/').filter(|s| !s.is_empty()).collect();
    for segment in &segments[..segments.len().saturating_sub(1)] {
        path.push(segment);
    }
    let name = segments.last().copied().unwrap_or("_root");
    let suffixed = pulsar_settings::plugin::suffixed_owners();
    match suffixed.iter().find(|(suffixed, _)| suffixed == owner) {
        Some((_, suffix)) => path.push(format!("{name}.{suffix}.toml")),
        None => path.push(format!("{name}.toml")),
    }
    path
}

/// `<group>.toml` for `owner`, whatever file its group is saved in now.
fn plain_layer_file(root: &Path, owner: &str) -> PathBuf {
    let mut path = root.join(NS);
    path.extend(owner.split('/').filter(|s| !s.is_empty()));
    let name = path
        .file_name()
        .map_or("_root".into(), |name| name.to_owned());
    path.set_file_name(format!("{}.toml", name.to_string_lossy()));
    path
}

/// Where overrides of a suffixed group may still be under a name its tool
/// reads: the group's own plain file first, then those it was moved from.
fn claimed_files(root: &Path, owner: &str) -> Vec<PathBuf> {
    let mut files = vec![plain_layer_file(root, owner)];
    for moved in pulsar_plugins::registered::<pulsar_settings::plugin::SettingsMove>() {
        if pulsar_settings::plugin::owner_of(moved.origin, moved.id) == owner {
            files.push(plain_layer_file(root, moved.from));
        }
    }
    files
}

/// Rename the saved overrides of suffixed groups away from the names their
/// tools read. Nothing is lost: where the new file already holds something
/// else, the old one is kept beside it as `<group>.toml.bak`.
fn release_claimed_names(root: &Path) {
    let Ok(provider) = LocalFsProvider::with_root(root.to_path_buf()) else {
        return;
    };
    for (owner, _) in pulsar_settings::plugin::suffixed_owners() {
        let to = layer_file(root, &owner);
        for old in claimed_files(root, &owner) {
            if !provider.exists(&old).unwrap_or(false) {
                continue;
            }
            let renamed = (|| {
                let bytes = provider.read_file(&old)?;
                let kept = if !provider.exists(&to).unwrap_or(false) {
                    Some(to.clone())
                } else if provider.read_file(&to)? != bytes {
                    Some(old.with_extension("toml.bak"))
                } else {
                    None
                };
                if let Some(kept) = &kept {
                    if let Some(dir) = kept.parent() {
                        engine_fs::virtual_fs::create_dir_all(dir)?;
                    }
                    provider.write_file_atomically(kept, &bytes)?;
                }
                provider.delete_path(&old)?;
                anyhow::Ok(kept)
            })();
            match renamed {
                Ok(Some(kept)) => tracing::info!(
                    "plugin settings: moved {} to {}",
                    old.display(),
                    kept.display()
                ),
                Ok(None) => {}
                Err(error) => {
                    tracing::error!("plugin settings: cannot move {}: {error:#}", old.display())
                }
            }
        }
    }
}

/// Read one owner's file into raw TOML values (missing: empty).
fn read_table(root: &Path, owner: &str) -> anyhow::Result<toml::Table> {
    read_table_at(root, layer_file(root, owner))
}

fn read_table_at(root: &Path, path: PathBuf) -> anyhow::Result<toml::Table> {
    let provider = LocalFsProvider::with_root(root.to_path_buf())
        .with_context(|| format!("cannot access {}", root.display()))?;
    let bytes = match provider.read_file(&path) {
        Ok(bytes) => bytes,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(toml::Table::new());
        }
        Err(error) => return Err(error.context(format!("failed to read {}", path.display()))),
    };
    let text =
        String::from_utf8(bytes).with_context(|| format!("{} is not UTF-8", path.display()))?;
    toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
}

/// The plugin settings `owner` overrides, straight from the project's files,
/// with no editor and no database: the keys the project overrides, as raw
/// TOML. For `pulsar package`, CI and anything else that runs headless.
pub fn read_project_layer(project_root: &Path, owner: &str) -> anyhow::Result<toml::Table> {
    let root = project_root.join(".pulsar");
    let table = read_table(&root, owner)?;
    if !table.is_empty() {
        return Ok(table);
    }
    // A project the editor has not opened since a group moved still has the
    // values under the old owner path (the editor copies them on open).
    let suffixed = pulsar_settings::plugin::suffixed_owners();
    if suffixed.iter().any(|(suffixed, _)| suffixed == owner) {
        for file in claimed_files(&root, owner) {
            let old = read_table_at(&root, file)?;
            if !old.is_empty() {
                return Ok(old);
            }
        }
    }
    for moved in pulsar_plugins::registered::<pulsar_settings::plugin::SettingsMove>() {
        if pulsar_settings::plugin::owner_of(moved.origin, moved.id) == owner {
            let old = read_table(&root, moved.from)?;
            if !old.is_empty() {
                return Ok(old);
            }
        }
    }
    Ok(table)
}

/// Move the saved values of groups a plugin took over from another owner path
/// (`pulsar_settings::plugin::SettingsMove`) to the group's own: the old file
/// is copied when it exists and the new one does not. The old file stays, so an
/// editor build from before the move still finds its values (#1944).
fn apply_moves<'a>(
    root: &Path,
    moves: impl IntoIterator<Item = &'a pulsar_settings::plugin::SettingsMove>,
) {
    let Ok(provider) = LocalFsProvider::with_root(root.to_path_buf()) else {
        return;
    };
    for moved in moves {
        let to = pulsar_settings::plugin::owner_of(moved.origin, moved.id);
        let (from_file, to_file) = (layer_file(root, moved.from), layer_file(root, &to));
        if !provider.exists(&from_file).unwrap_or(false) {
            continue;
        }
        if provider.exists(&to_file).unwrap_or(false) {
            tracing::warn!(
                "plugin settings: {} and {} both exist; keeping {}",
                from_file.display(),
                to_file.display(),
                to_file.display()
            );
            continue;
        }
        let moved_to = match to_file.parent() {
            Some(dir) => engine_fs::virtual_fs::create_dir_all(dir),
            None => Ok(()),
        }
        .and_then(|()| provider.copy(&from_file, &to_file));
        match moved_to {
            Ok(()) => tracing::info!(
                "plugin settings: copied {} to {}",
                from_file.display(),
                to_file.display()
            ),
            Err(error) => tracing::error!(
                "plugin settings: cannot copy {} to {}: {error:#}",
                from_file.display(),
                to_file.display()
            ),
        }
    }
}

/// Plugin settings used to have a per-user layer in the editor's config
/// directory. They are project settings now: say so once for any such file
/// still there, so a value that stopped applying is not a mystery.
fn report_retired_user_layer(owners: &[String]) {
    static REPORTED: std::sync::Once = std::sync::Once::new();
    REPORTED.call_once(|| {
        let user_root = GlobalSettings::new().config_dir().to_path_buf();
        for owner in owners {
            let file = layer_file(&user_root, owner);
            if engine_fs::virtual_fs::exists(&file).unwrap_or(false) {
                tracing::warn!(
                    "plugin settings are project settings now: {} is no longer read; set its values in Project Settings",
                    file.display()
                );
            }
        }
    });
}

fn project_root_of(project: &Path) -> PathBuf {
    project.join(".pulsar")
}

/// The owners registered under the plugin namespace.
fn owners() -> Vec<String> {
    let mut owners: Vec<String> = global_config()
        .list_owners(NS)
        .into_iter()
        .map(|segments| segments.join("/"))
        .collect();
    owners.sort();
    owners
}

/// One writer drains the pending owners. An edit during a listener, including
/// one from the watcher thread, queues its owner and returns without waiting.
/// The writer releases its slot while still holding STATE so no edit gets lost.
fn commit(mut state: MutexGuard<'_, State>, owners: impl IntoIterator<Item = String>) {
    static WRITER: Mutex<()> = Mutex::new(());
    state.pending.extend(owners);
    let Some(_writer) = WRITER.try_lock() else {
        return;
    };
    while let Some(owner) = state.pending.pop_first() {
        let Some(handle) = global_config().owner_handle(NS, &owner) else {
            continue;
        };
        for info in handle.list_settings() {
            if info.read_only {
                continue;
            }
            let wanted = state
                .project
                .get(&owner)
                .and_then(|layer| layer.get(&info.key))
                .cloned()
                .unwrap_or_else(|| info.default_value.clone());
            if wanted == info.current_value {
                continue;
            }
            MutexGuard::unlocked(&mut state, || {
                if let Err(error) = handle.set(&info.key, wanted) {
                    tracing::warn!("plugin setting `{owner}.{}`: {error}", info.key);
                    let _ = handle.reset_to_default(&info.key);
                }
            });
            // A newer edit supersedes the remaining values in this snapshot.
            if state.pending.contains(&owner) {
                break;
            }
        }
    }
}

/// Bring plugin settings in line with the enabled plugins and `project`
/// (the open project, if any): register the enabled plugins' groups and
/// withdraw the disabled ones, reload the project's overrides and apply the
/// effective values. Called when a project is set; call again after the
/// plugin set changes.
pub fn activate(project: Option<&Path>) {
    pulsar_settings::plugin::sync(global_config());
    crate::settings::GlobalSettings::new().sync_plugin_settings();
    let project_dir = project.map(project_root_of);
    let watched = project.map(reload::watch_root);
    if let Some(root) = &project_dir {
        release_claimed_names(root);
        apply_moves(
            root,
            pulsar_plugins::registered::<pulsar_settings::plugin::SettingsMove>(),
        );
    }
    let owners = owners();
    report_retired_user_layer(&owners);
    let mut state = STATE.lock();
    state.project.clear();
    state.raw.clear();
    state.dirty.clear();
    state.watches.clear();
    if let (Some(root), Some(watched)) = (&project_dir, &watched) {
        for owner in &owners {
            state.watches.push(reload::watch(root, watched, owner));
            let (layer, raw) = typed_layer(root, owner);
            if !layer.is_empty() {
                state.project.insert(owner.clone(), layer);
            }
            if !raw.is_empty() {
                state.raw.insert(owner.clone(), raw);
            }
        }
    }
    state.project_root = project_dir;
    commit(state, owners);
}

/// Re-register after the plugin set changed (without touching the open
/// project): newly enabled groups appear with their persisted values, the
/// groups of disabled plugins are withdrawn.
pub fn resync() {
    let project = STATE
        .lock()
        .project_root
        .clone()
        .and_then(|root| root.parent().map(Path::to_path_buf));
    activate(project.as_deref());
}

/// Whether a project is open (plugin settings can be changed).
pub fn has_project() -> bool {
    STATE.lock().project_root.is_some()
}

/// Whether the project overrides `owner.key` (otherwise the default is in
/// effect).
pub fn is_overridden(owner: &str, key: &str) -> bool {
    STATE
        .lock()
        .project
        .get(owner)
        .is_some_and(|layer| layer.contains_key(key))
}

/// Override `owner.key` in the project (validated against the schema),
/// update the effective value and notify listeners. The change is on disk
/// after [`save`].
pub fn set(owner: &str, key: &str, value: ConfigValue) -> anyhow::Result<()> {
    let handle = global_config()
        .owner_handle(NS, owner)
        .with_context(|| format!("plugin settings `{owner}` are not registered"))?;
    anyhow::ensure!(has_project(), "no project is open");
    // The schema decides what is legal, before the layer changes.
    handle.validate(key, &value)?;
    let mut guard = STATE.lock();
    let state = &mut *guard;
    state
        .project
        .entry(owner.to_string())
        .or_default()
        .insert(key.to_string(), value);
    remove_raw(state, owner, key);
    if !state.dirty.iter().any(|d| d == owner) {
        state.dirty.push(owner.to_string());
    }
    commit(guard, [owner.to_owned()]);
    Ok(())
}

fn remove_raw(state: &mut State, owner: &str, key: &str) -> bool {
    let mut raw = state.raw.get_mut(owner);
    let removed = raw.as_mut().is_some_and(|raw| raw.remove(key).is_some());
    if raw.is_some_and(|raw| raw.is_empty()) {
        state.raw.remove(owner);
    }
    removed
}

/// Remove the project's override of `owner.key` (the setting falls back to
/// its default).
pub fn reset(owner: &str, key: &str) {
    let mut guard = STATE.lock();
    let state = &mut *guard;
    let removed = state
        .project
        .get_mut(owner)
        .map(|layer| layer.remove(key).is_some())
        .unwrap_or(false);
    if state.project.get(owner).is_some_and(BTreeMap::is_empty) {
        state.project.remove(owner);
    }
    let removed_raw = remove_raw(state, owner, key);
    if (removed || removed_raw) && !state.dirty.iter().any(|d| d == owner) {
        state.dirty.push(owner.to_string());
    }
    commit(guard, [owner.to_owned()]);
}

fn write_layer(
    root: &Path,
    owner: &str,
    layer: Option<&BTreeMap<String, ConfigValue>>,
    raw: Option<&toml::Table>,
) -> anyhow::Result<()> {
    let mut table = raw.cloned().unwrap_or_default();
    if let Some(layer) = layer {
        table.extend(
            layer
                .iter()
                .map(|(key, value)| (key.clone(), crate::settings::config_value_to_toml(value))),
        );
    }
    write_table(root, owner, &table)
}

/// Write `table` as `owner`'s file, or remove the file when it is empty.
fn write_table(root: &Path, owner: &str, table: &toml::Table) -> anyhow::Result<()> {
    if !table.is_empty() {
        engine_fs::virtual_fs::create_dir_all(root)
            .with_context(|| format!("cannot create {}", root.display()))?;
    } else if !engine_fs::virtual_fs::exists(root).unwrap_or(false) {
        return Ok(());
    }
    let provider = LocalFsProvider::with_root(root.to_path_buf())
        .with_context(|| format!("cannot access {}", root.display()))?;
    let path = layer_file(root, owner);
    if table.is_empty() {
        return match provider.exists(&path) {
            Ok(true) => provider
                .delete_path(&path)
                .with_context(|| format!("failed to remove {}", path.display())),
            _ => Ok(()),
        };
    }
    let header = format!(
        "# PulsarConfig - {NS}/{owner}\n# Only the settings this project overrides are listed.\n\n"
    );
    let body = toml::to_string(table).context("failed to serialize plugin settings")?;
    provider
        .write_file_atomically(&path, format!("{header}{body}").as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))
}

/// Write the override of `owner.key` alone to the project's file, leaving the
/// owner's other entries as the file has them, so that an unsaved edit of
/// another setting stays unsaved. A setting with no override leaves the file.
pub fn save_key(owner: &str, key: &str) -> anyhow::Result<()> {
    let mut state = STATE.lock();
    let root = state.project_root.clone().context("no project is open")?;
    let value = state
        .project
        .get(owner)
        .and_then(|layer| layer.get(key))
        .cloned();
    let mut table = read_table(&root, owner)?;
    match &value {
        Some(value) => {
            table.insert(key.to_owned(), crate::settings::config_value_to_toml(value));
        }
        None => {
            table.remove(key);
        }
    }
    write_table(&root, owner, &table)?;
    // With nothing left unsaved, the file may be reloaded again when another
    // program changes it.
    // Entries the schema cannot read are kept as written, so they count too.
    let mut held = state.raw.get(owner).cloned().unwrap_or_default();
    held.extend(
        state
            .project
            .get(owner)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), crate::settings::config_value_to_toml(value))),
    );
    if held == table {
        state.dirty.retain(|dirty| dirty != owner);
    }
    Ok(())
}

/// Write every owner whose overrides changed since the last save.
pub fn save() -> anyhow::Result<()> {
    let mut state = STATE.lock();
    let dirty = std::mem::take(&mut state.dirty);
    let Some(root) = state.project_root.clone() else {
        return Ok(());
    };
    let mut errors = Vec::new();
    for owner in dirty {
        let raw = state.raw.get(&owner);
        if let Err(error) = write_layer(&root, &owner, state.project.get(&owner), raw) {
            errors.push(format!("{owner}: {error:#}"));
            state.dirty.push(owner);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "failed to save plugin settings:\n{}",
            errors.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_config::{FieldType, NamespaceSchema, SchemaEntry, Validator};
    use pulsar_settings::plugin::{sync_with, PluginSettings};

    fn schema() -> NamespaceSchema {
        NamespaceSchema::new("Scoped", "project layer test")
            .setting(
                "level",
                SchemaEntry::new("Level", 1_i64)
                    .page("General")
                    .field_type(FieldType::NumberInput {
                        min: None,
                        max: None,
                        step: None,
                    })
                    .validator(Validator::int_range(0, 10)),
            )
            .setting("name", SchemaEntry::new("Name", "base"))
            .setting("trace", SchemaEntry::new("Trace", false))
    }

    const SETTINGS: PluginSettings = PluginSettings {
        origin: "engine:scoped_test",
        id: "",
        schema,
    };

    fn temp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pulsar_plugin_settings_{label}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn watches_the_index_root_before_the_settings_directory_exists() {
        let project = temp("alias");
        let subdir = project.join("subdir");
        std::fs::create_dir(&subdir).unwrap();
        let indexed = engine_fs::virtual_fs::canonicalize(&project).unwrap();
        assert_eq!(
            reload::watch_root(&subdir.join("..")),
            indexed.join(".pulsar")
        );
        assert!(!project.join(".pulsar").exists());
        std::fs::remove_dir_all(project).unwrap();
    }

    static STATE_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// The tests share the process-wide database and layer, so they run as
    /// one sequence.
    #[test]
    fn the_project_overrides_the_default_and_persists() {
        let _serial = STATE_TEST_LOCK.lock();
        let project_dir = temp("project");
        let owner = "engine.scoped_test";
        sync_with(global_config(), [&SETTINGS], |_| true);
        {
            let mut state = STATE.lock();
            *state = State::default();
        }
        assert!(
            set(owner, "level", ConfigValue::Int(4)).is_err(),
            "no project is open"
        );
        STATE.lock().project_root = Some(project_dir.join(".pulsar"));
        let level = || {
            global_config()
                .get(NS, owner, "level")
                .unwrap()
                .as_int()
                .unwrap()
        };
        assert_eq!(level(), 1);
        assert!(!is_overridden(owner, "level"));

        // A listener may call back into the layer (it runs with no lock held).
        let heard = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = heard.clone();
        let _listener = global_config()
            .owner_handle(NS, owner)
            .unwrap()
            .on_change("level", move |_| {
                let _ = is_overridden("engine.scoped_test", "level");
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            })
            .unwrap();

        set(owner, "level", ConfigValue::Int(4)).unwrap();
        assert_eq!(level(), 4);
        assert_eq!(heard.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(is_overridden(owner, "level"));

        assert!(set(owner, "level", ConfigValue::Int(99)).is_err());
        assert_eq!(level(), 4, "a rejected value changes nothing");

        save().unwrap();
        let project_file = layer_file(&project_dir.join(".pulsar"), owner);
        let table: toml::Table =
            toml::from_str(&std::fs::read_to_string(&project_file).unwrap()).unwrap();
        assert_eq!(table.len(), 1, "only the overridden key is written");
        assert_eq!(table["level"].as_integer(), Some(4));

        reset(owner, "level");
        assert_eq!(level(), 1, "reset falls back to the default");
        save().unwrap();
        assert!(!project_file.exists(), "an empty layer removes its file");

        // The project layer is readable headlessly.
        set(owner, "name", ConfigValue::String("team".into())).unwrap();
        save().unwrap();
        let headless = read_project_layer(&project_dir, owner).unwrap();
        assert_eq!(headless["name"].as_str(), Some("team"));
        let (layer, raw) = typed_layer(&project_dir.join(".pulsar"), owner);
        assert_eq!(layer["name"], ConfigValue::String("team".into()));
        assert!(raw.is_empty());
        reload::test_external_edits(&project_dir, owner, &heard);
        writes_from_many_threads_do_not_deadlock(owner);

        let _ = std::fs::remove_dir_all(project_dir);
    }

    /// The layer's locks are taken in one order (writer, then state, neither
    /// held while a listener runs): writers, savers, readers and a listener that
    /// writes back all finish.
    fn writes_from_many_threads_do_not_deadlock(owner: &'static str) {
        let _listener = global_config()
            .owner_handle(NS, owner)
            .unwrap()
            .on_change("level", move |_| {
                let _ = set(owner, "name", ConfigValue::String("heard".into()));
            })
            .unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        for worker in 0..4_i64 {
            let done = done.clone();
            std::thread::spawn(move || {
                for round in 0..100 {
                    match (worker + round) % 4 {
                        0 => set(owner, "level", ConfigValue::Int(round % 10)).unwrap(),
                        1 => reset(owner, "level"),
                        2 => save().unwrap(),
                        _ => {
                            let _ = is_overridden(owner, "level");
                        }
                    }
                }
                done.send(()).unwrap();
            });
        }
        for _ in 0..4 {
            finished
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("a thread is stuck or panicked");
        }
    }

    /// A group a plugin took over keeps the values saved under its old owner
    /// path: the file is copied (the old one stays for older editor builds), an
    /// existing new file is never overwritten.
    #[test]
    fn a_moved_group_keeps_its_saved_values() {
        use pulsar_settings::plugin::SettingsMove;
        let moved = SettingsMove {
            origin: "engine:moved_test",
            id: "server",
            from: "engine.old_home/server",
        };
        let root = temp("moved");
        let old = layer_file(&root, moved.from);
        let new = layer_file(
            &root,
            &pulsar_settings::plugin::owner_of(moved.origin, moved.id),
        );
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "path = \"C:/tools/server.exe\"\n").unwrap();

        apply_moves(&root, [&moved]);
        assert!(old.exists(), "the old file stays for older editor builds");
        assert_eq!(
            std::fs::read_to_string(&new).unwrap(),
            "path = \"C:/tools/server.exe\"\n",
            "with its values"
        );

        // A second pass, or a new file already there, changes nothing.
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "path = \"other\"\n").unwrap();
        apply_moves(&root, [&moved]);
        assert!(
            old.exists(),
            "an existing new file is not overwritten, the old stays"
        );
        assert_eq!(
            std::fs::read_to_string(&new).unwrap(),
            "path = \"C:/tools/server.exe\"\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    pulsar_plugins::inventory::submit! {
        pulsar_settings::plugin::SettingsMove {
            origin: pulsar_plugins::engine_origin!(),
            id: "headless_moved",
            from: "engine.headless_old/server",
        }
    }

    /// A headless read (`pulsar package`) of a project the editor has not opened
    /// since a group moved finds the values under the old owner path.
    #[test]
    fn a_headless_read_falls_back_to_a_moved_groups_old_file() {
        let project = temp("headless_moved");
        let root = project.join(".pulsar");
        let old = layer_file(&root, "engine.headless_old/server");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(
            &old,
            "level = 3
",
        )
        .unwrap();
        let owner =
            pulsar_settings::plugin::owner_of(pulsar_plugins::engine_origin!(), "headless_moved");
        let table = read_project_layer(&project, &owner).unwrap();
        assert_eq!(
            table.get("level").and_then(toml::Value::as_integer),
            Some(3)
        );
        // The new file, once there, is what counts.
        let new = layer_file(&root, &owner);
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(
            &new,
            "level = 5
",
        )
        .unwrap();
        let table = read_project_layer(&project, &owner).unwrap();
        assert_eq!(
            table.get("level").and_then(toml::Value::as_integer),
            Some(5)
        );
        let _ = std::fs::remove_dir_all(project);
    }

    fn project_with_file(label: &str, text: &str) -> (PathBuf, PathBuf) {
        let project_dir = temp(label);
        sync_with(global_config(), [&SETTINGS], |_| true);
        *STATE.lock() = State::default();
        let root = project_dir.join(".pulsar");
        let file = layer_file(&root, "engine.scoped_test");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        (project_dir, file)
    }

    #[test]
    fn unknown_settings_survive_a_save_of_another_setting() {
        let _serial = STATE_TEST_LOCK.lock();
        let owner = "engine.scoped_test";
        let (project_dir, file) = project_with_file("unknown", "spacing = 4\n");

        activate(Some(&project_dir));
        set(owner, "trace", ConfigValue::Bool(true)).unwrap();
        save().unwrap();

        let table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(table["trace"].as_bool(), Some(true));
        assert_eq!(table["spacing"].as_integer(), Some(4));
        activate(None);
        let _ = std::fs::remove_dir_all(project_dir);
    }

    #[test]
    fn a_file_with_only_unknown_keys_survives_resetting_the_last_override() {
        let _serial = STATE_TEST_LOCK.lock();
        let owner = "engine.scoped_test";
        let (project_dir, file) =
            project_with_file("only_unknown", "level = 4\n\"future.setting\" = \"kept\"\n");

        activate(Some(&project_dir));
        reset(owner, "level");
        save().unwrap();

        let table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(file.exists(), "a file with kept keys is not deleted");
        assert!(!table.contains_key("level"));
        assert_eq!(table["future.setting"].as_str(), Some("kept"));
        activate(None);
        let _ = std::fs::remove_dir_all(project_dir);
    }

    #[test]
    fn a_wrong_type_value_survives_saving_another_key() {
        let _serial = STATE_TEST_LOCK.lock();
        let owner = "engine.scoped_test";
        let (project_dir, file) = project_with_file("wrong_type", "level = \"not a number\"\n");

        activate(Some(&project_dir));
        set(owner, "name", ConfigValue::String("saved".into())).unwrap();
        save().unwrap();

        let table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(table["level"].as_str(), Some("not a number"));
        assert_eq!(table["name"].as_str(), Some("saved"));

        set(owner, "level", ConfigValue::Int(5)).unwrap();
        save().unwrap();
        let table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(table["level"].as_integer(), Some(5));
        activate(None);
        let _ = std::fs::remove_dir_all(project_dir);
    }

    fn server_group() -> Vec<pulsar_settings::plugin::SettingsGroup> {
        vec![pulsar_settings::plugin::SettingsGroup {
            origin: pulsar_plugins::engine_origin!(),
            id: "demo-analyzer",
            schema: std::sync::Arc::new(schema),
            file_suffix: Some("server"),
        }]
    }

    pulsar_plugins::inventory::submit! {
        pulsar_settings::plugin::SettingsGroups {
            origin: pulsar_plugins::engine_origin!(),
            id: "engine_state.test_servers",
            groups: server_group,
        }
    }

    pulsar_plugins::inventory::submit! {
        pulsar_settings::plugin::SettingsMove {
            origin: pulsar_plugins::engine_origin!(),
            id: "demo-analyzer",
            from: "engine.demo_old/demo-analyzer",
        }
    }

    /// A server reads `<its name>.toml` anywhere in the project as its own
    /// configuration, so its group is saved under another name, and what was
    /// saved under that one is carried over.
    #[test]
    fn a_servers_overrides_leave_the_name_it_reads() {
        let root = temp("claimed");
        let owner =
            pulsar_settings::plugin::owner_of(pulsar_plugins::engine_origin!(), "demo-analyzer");
        let new = layer_file(&root, &owner);
        assert!(
            new.ends_with("demo-analyzer.server.toml"),
            "{}",
            new.display()
        );
        let plain = plain_layer_file(&root, &owner);
        let moved = plain_layer_file(&root, "engine.demo_old/demo-analyzer");
        std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        let read = |path: &Path| std::fs::read_to_string(path).unwrap();

        // A headless read of a project the editor has not opened since.
        std::fs::write(&plain, "level = 3\n").unwrap();
        let project = root.join("project");
        let old = plain_layer_file(&project.join(".pulsar"), &owner);
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "level = 4\n").unwrap();
        let headless = read_project_layer(&project, &owner).unwrap();
        assert_eq!(headless["level"].as_integer(), Some(4));

        release_claimed_names(&root);
        assert!(!plain.exists());
        assert_eq!(read(&new), "level = 3\n");

        // An older editor writes the old names again: the new file wins, and
        // what differs from it is kept.
        std::fs::write(&plain, "level = 3\n").unwrap();
        std::fs::write(&moved, "level = 9\n").unwrap();
        release_claimed_names(&root);
        assert!(!plain.exists() && !moved.exists());
        assert!(
            !plain.with_extension("toml.bak").exists(),
            "nothing differed"
        );
        assert_eq!(read(&moved.with_extension("toml.bak")), "level = 9\n");
        assert_eq!(read(&new), "level = 3\n");
        let _ = std::fs::remove_dir_all(root);
    }
}
