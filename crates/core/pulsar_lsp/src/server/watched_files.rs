//! Client-side `workspace/didChangeWatchedFiles` for one server process.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use engine_fs::virtual_fs as vfs;
use engine_fs::watchers::{FileWatch, Touched, WatchFolder};
use globset::{GlobBuilder, GlobMatcher};
use pulsar_language::spec::ServerContext;
use serde_json::{json, Value};

use crate::path_utils::{path_to_uri, uri_to_path};
use crate::protocol::Connection;

const CREATE: u64 = 1;
const CHANGE: u64 = 2;
const DELETE: u64 = 4; // WatchKind bit; FileChangeType Deleted is 3.
const ALL_KINDS: u64 = CREATE | CHANGE | DELETE;
const DELETED: u64 = 3;
const METHOD: &str = "workspace/didChangeWatchedFiles";
type Stamp = (Option<u128>, u64);
type Registrations = BTreeMap<String, Vec<Watcher>>;

struct Watcher {
    base: PathBuf,
    glob: GlobMatcher,
    kind: u64,
}

impl Watcher {
    fn matches(&self, path: &Path) -> bool {
        path.strip_prefix(&self.base)
            .is_ok_and(|rel| self.glob.is_match(rel.to_string_lossy().replace('\\', "/")))
    }
}

#[derive(Clone)]
struct BurstSender {
    pending: Arc<Mutex<Option<Touched>>>,
    wake: flume::Sender<()>,
}

impl BurstSender {
    fn send(&self, touched: &Touched) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        match pending.as_mut() {
            Some(queued) => queued.add(touched.clone()),
            None => *pending = Some(touched.clone()),
        }
        drop(pending);
        let _ = self.wake.try_send(());
    }
}

struct State {
    connection: Arc<Connection>,
    label: String,
    /// Canonical project root, matching the file index and watcher paths.
    project_root: PathBuf,
    /// Canonical workspace root used to subscribe and match paths.
    workspace_root: PathBuf,
    /// Workspace root as the server names it, without resolving links.
    server_root: PathBuf,
    watch_folder: WatchFolder,
    logged_outside: bool,
    logged_invalid: BTreeSet<String>,
    registrations: Registrations,
    watches: BTreeMap<PathBuf, FileWatch>,
    snapshot: BTreeMap<PathBuf, Stamp>,
    bursts: BurstSender,
}

pub(super) struct WatchedFiles(Arc<Mutex<State>>);

impl WatchedFiles {
    pub(super) fn new(
        connection: Arc<Connection>,
        context: &ServerContext,
        watch_folder: WatchFolder,
        label: &str,
    ) -> Self {
        let (wake, bursts) = flume::bounded(1);
        let pending = Arc::new(Mutex::new(None));
        let label = label.to_owned();
        let state = State {
            connection,
            label: label.clone(),
            project_root: canonical_or(&context.project_root),
            workspace_root: canonical_or(&context.root),
            server_root: engine_fs::normalize_absolute_path(context.root.clone()),
            watch_folder,
            logged_outside: false,
            logged_invalid: BTreeSet::new(),
            registrations: BTreeMap::new(),
            watches: BTreeMap::new(),
            snapshot: BTreeMap::new(),
            bursts: BurstSender {
                pending: Arc::clone(&pending),
                wake,
            },
        };
        let state = Arc::new(Mutex::new(state));
        let weak = Arc::downgrade(&state);
        let spawned = editor_task_queue::spawn_thread(
            editor_task_queue::ThreadSpec::new(
                format!("lsp watched files: {label}"),
                editor_task_queue::ThreadRole::Io,
            )
            .owner("pulsar_lsp"),
            move || run_bursts(weak, bursts, pending),
        );
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the watched files worker");
        }
        Self(state)
    }

    pub(super) fn register(&mut self, params: &Value) {
        let Some(entries) = params.get("registrations").and_then(Value::as_array) else {
            return;
        };
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = false;
        for entry in entries {
            let (Some(id), Some(METHOD)) = (
                entry.get("id").and_then(Value::as_str),
                entry.get("method").and_then(Value::as_str),
            ) else {
                continue;
            };
            let watchers = parse_watchers(entry, &mut state);
            state.registrations.insert(id.to_owned(), watchers);
            changed = true;
        }
        if changed {
            self.rebuild(&mut state);
        }
    }

    pub(super) fn unregister(&mut self, params: &Value) {
        let list = params["unregisterations"]
            .as_array()
            .or_else(|| params["unregistrations"].as_array());
        let Some(list) = list else { return };
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = state.registrations.len();
        for entry in list {
            if let Some(id) = entry.get("id").and_then(Value::as_str) {
                state.registrations.remove(id);
            }
        }
        if state.registrations.len() != before {
            self.rebuild(&mut state);
        }
    }

    fn rebuild(&self, state: &mut State) {
        let roots: BTreeSet<_> = watchers(&state.registrations)
            .map(|watcher| watcher.base.clone())
            .collect();
        let watch = state.watch_folder;
        let bursts = state.bursts.clone();
        for root in &roots {
            if !state.watches.contains_key(root) {
                let bursts = bursts.clone();
                let watcher = watch(root.clone(), Box::new(move |t| bursts.send(t)));
                state.watches.insert(root.clone(), watcher);
            }
        }
        state.watches.retain(|root, _| roots.contains(root));

        let registrations = &state.registrations;
        let mut snapshot: BTreeMap<PathBuf, Stamp> = state
            .snapshot
            .iter()
            .filter(|(path, _)| watchers(registrations).any(|w| w.matches(path)))
            .map(|(path, stamp)| (path.clone(), *stamp))
            .collect();
        let files = roots.iter().flat_map(|root| files_under(root));
        let fresh: Vec<_> = files
            .filter(|path| watchers(registrations).any(|w| w.matches(path)))
            .filter(|path| !snapshot.contains_key(path))
            .filter_map(|path| stamp(&path).map(|stamp| (path, stamp)))
            .collect();
        snapshot.extend(fresh);
        state.snapshot = snapshot;
    }
}

fn watchers(registrations: &Registrations) -> impl Iterator<Item = &Watcher> {
    registrations.values().flatten()
}

fn parse_watchers(entry: &Value, state: &mut State) -> Vec<Watcher> {
    let Some(items) = entry["registerOptions"]["watchers"].as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| parse_watcher(item, state))
        .collect()
}

fn parse_watcher(item: &Value, state: &mut State) -> Option<Watcher> {
    let kind = item["kind"].as_u64().unwrap_or(ALL_KINDS);
    let (base, pattern) = match item.get("globPattern")? {
        Value::String(pattern) => {
            let path = engine_fs::normalize_absolute_path(PathBuf::from(pattern.as_str()));
            if path.is_absolute() {
                let relative = path
                    .strip_prefix(&state.workspace_root)
                    .or_else(|_| path.strip_prefix(&state.server_root));
                let Ok(relative) = relative else {
                    log_outside_project(state, &path);
                    return None;
                };
                let relative = relative.to_string_lossy().replace('\\', "/");
                (state.workspace_root.clone(), relative)
            } else {
                (state.workspace_root.clone(), pattern.to_owned())
            }
        }
        Value::Object(relative) => (
            canonical_or(&uri_to_path(relative.get("baseUri")?.as_str()?)),
            relative.get("pattern")?.as_str()?.to_owned(),
        ),
        _ => return None,
    };
    if !base.starts_with(&state.project_root) {
        log_outside_project(state, &base);
        return None;
    }
    let mut builder = GlobBuilder::new(pattern.trim_start_matches("./"));
    let glob = match builder.literal_separator(true).build() {
        Ok(glob) => glob.compile_matcher(),
        Err(_) => {
            if state.logged_invalid.insert(pattern.clone()) {
                tracing::debug!(
                    server = %state.label,
                    pattern = %pattern,
                    "invalid file watcher pattern"
                );
            }
            return None;
        }
    };
    Some(Watcher { base, glob, kind })
}

fn log_outside_project(state: &mut State, path: &Path) {
    if !state.logged_outside {
        state.logged_outside = true;
        tracing::debug!(
            server = %state.label,
            path = %path.display(),
            "file watcher outside the project is not watched"
        );
    }
}

fn canonical_or(path: &Path) -> PathBuf {
    let canonical = vfs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    engine_fs::normalize_absolute_path(canonical)
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = vfs::metadata(path).ok()?;
    (!meta.is_dir).then(|| (meta.modified_nanos(), meta.size))
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    if vfs::metadata(root).is_ok_and(|meta| !meta.is_dir) {
        return vec![root.to_owned()];
    }
    vfs::manifest(root)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| (!entry.is_dir).then(|| root.join(entry.path)))
        .collect()
}

fn run_bursts(
    state: Weak<Mutex<State>>,
    wake: flume::Receiver<()>,
    pending: Arc<Mutex<Option<Touched>>>,
) {
    while wake.recv().is_ok() {
        loop {
            let touched = pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let Some(touched) = touched else {
                break;
            };
            send_changes(&state, &touched);
        }
    }
}

fn send_changes(weak: &Weak<Mutex<State>>, touched: &Touched) {
    let Some(shared) = weak.upgrade() else {
        return;
    };
    let (connection, label, changes) = {
        let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = state.changes(touched);
        let changes: Vec<Value> = changed
            .into_iter()
            .map(|(path, kind)| {
                let path = state.server_path(&path);
                json!({ "uri": path_to_uri(&path), "type": kind })
            })
            .collect();
        (state.connection.clone(), state.label.clone(), changes)
    };
    drop(shared);
    if !changes.is_empty() {
        if let Err(error) = connection.notify(METHOD, json!({ "changes": changes })) {
            tracing::debug!(server = %label, %error, "could not send watched file changes");
        }
    }
}

impl State {
    /// The path as the server knows it, below its workspace root.
    fn server_path(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.workspace_root)
            .map(|relative| self.server_root.join(relative))
            .unwrap_or_else(|_| path.to_owned())
    }

    fn changes(&mut self, touched: &Touched) -> Vec<(PathBuf, u64)> {
        let mut paths = BTreeSet::new();
        match touched {
            Touched::All => {
                for root in self.watches.keys() {
                    paths.extend(files_under(root));
                }
                paths.extend(self.snapshot.keys().cloned());
            }
            Touched::These(touched) => {
                for path in touched {
                    if vfs::metadata(path).is_ok_and(|meta| meta.is_dir) {
                        paths.extend(files_under(path));
                    } else {
                        paths.insert(path.clone());
                    }
                    paths.extend(
                        self.snapshot
                            .range(path.clone()..)
                            .map(|(known, _)| known)
                            .take_while(|known| known.starts_with(path))
                            .cloned(),
                    );
                }
            }
        }
        let mut changes = Vec::new();
        for path in paths {
            let matching: Vec<&Watcher> = watchers(&self.registrations)
                .filter(|watcher| watcher.matches(&path))
                .collect();
            if matching.is_empty() {
                continue;
            }
            let before = self.snapshot.get(&path).copied();
            let after = stamp(&path);
            if before == after {
                continue;
            }
            let (kind_bit, change_type) = match (before, after) {
                (None, Some(_)) => (CREATE, CREATE),
                (Some(_), Some(_)) => (CHANGE, CHANGE),
                _ => (DELETE, DELETED),
            };
            if matching.iter().any(|watcher| watcher.kind & kind_bit != 0) {
                changes.push((path.clone(), change_type));
            }
            match after {
                Some(stamp) => self.snapshot.insert(path, stamp),
                None => self.snapshot.remove(&path),
            };
        }
        changes.sort();
        changes
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_watcher_base_and_uri_have_no_verbatim_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let context = ServerContext {
            root: directory.path().to_owned(),
            project_root: directory.path().to_owned(),
            settings: pulsar_language::settings::ServerSettings::default(),
        };
        let watched = WatchedFiles::new(
            Connection::new(std::io::sink(), "test"),
            &context,
            engine_fs::watchers::watch_folder_boxed,
            "test",
        );
        let mut state = watched.0.lock().unwrap();
        assert!(!state.workspace_root.to_string_lossy().starts_with(r"\\?\"));
        assert!(!state.project_root.to_string_lossy().starts_with(r"\\?\"));
        assert!(!state.server_root.to_string_lossy().starts_with(r"\\?\"));
        let watcher = parse_watcher(&json!({ "globPattern": "**/*.rs" }), &mut state).unwrap();
        assert!(!watcher.base.to_string_lossy().starts_with(r"\\?\"));
        let uri = path_to_uri(&state.workspace_root.join("src").join("a.rs"));
        let rest = uri.strip_prefix("file:///").expect("a drive file URI");
        let bytes = rest.as_bytes();
        assert!(bytes[0].is_ascii_alphabetic(), "{uri}");
        assert_eq!(bytes[1], b':', "{uri}");
        assert_eq!(bytes[2], b'/', "{uri}");
    }
}
