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

const CREATE: u8 = 1;
const CHANGE: u8 = 2;
const DELETE: u8 = 4;
const ALL: u8 = CREATE | CHANGE | DELETE;
const METHOD: &str = "workspace/didChangeWatchedFiles";
type Stamp = (Option<u128>, u64);
type Registrations = BTreeMap<String, Vec<Watcher>>;

struct Watcher {
    base: PathBuf,
    glob: GlobMatcher,
    kind: u8,
}

impl Watcher {
    fn matches(&self, path: &Path) -> bool {
        path.strip_prefix(&self.base)
            .is_ok_and(|rel| self.glob.is_match(rel.to_string_lossy().replace('\\', "/")))
    }
}

struct State {
    connection: Arc<Connection>,
    label: String,
    project_root: PathBuf,
    workspace_root: PathBuf,
    watch: WatchFolder,
    outside_logged: bool,
    regs: Registrations,
    watches: BTreeMap<PathBuf, FileWatch>,
    snapshot: BTreeMap<PathBuf, Stamp>,
}

pub(super) struct WatchedFiles(Arc<Mutex<State>>);

impl WatchedFiles {
    pub(super) fn new(
        connection: Arc<Connection>,
        context: &ServerContext,
        watch: WatchFolder,
        label: &str,
    ) -> Self {
        let state = State {
            connection,
            label: label.to_owned(),
            project_root: canonical_or(&context.project_root),
            workspace_root: canonical_or(&context.root),
            watch,
            outside_logged: false,
            regs: BTreeMap::new(),
            watches: BTreeMap::new(),
            snapshot: BTreeMap::new(),
        };
        Self(Arc::new(Mutex::new(state)))
    }

    pub(super) fn register(&mut self, params: &Value) {
        let Some(registrations) = params.get("registrations").and_then(Value::as_array) else {
            return;
        };
        let mut state = self.lock();
        let mut changed = false;
        for registration in registrations {
            let (Some(id), Some("workspace/didChangeWatchedFiles")) = (
                registration.get("id").and_then(Value::as_str),
                registration.get("method").and_then(Value::as_str),
            ) else {
                continue;
            };
            let entries = registration["registerOptions"]["watchers"].as_array();
            let watchers = entries.map(|list| {
                list.iter()
                    .filter_map(|item| parse_watcher(item, &mut state))
                    .collect()
            });
            state.regs.insert(id.into(), watchers.unwrap_or_default());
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
        let mut state = self.lock();
        let before = state.regs.len();
        for registration in list {
            if let Some(id) = registration.get("id").and_then(Value::as_str) {
                state.regs.remove(id);
            }
        }
        if state.regs.len() != before {
            self.rebuild(&mut state);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn rebuild(&self, state: &mut State) {
        let roots: BTreeSet<PathBuf> = watchers(&state.regs).map(|w| w.base.clone()).collect();
        let files = roots.iter().flat_map(|root| files_under(root));
        let snapshot = files.filter(|path| watchers(&state.regs).any(|w| w.matches(path)));
        let snapshot = snapshot.filter_map(|path| stamp(&path).map(|stamp| (path, stamp)));
        state.snapshot = snapshot.collect();
        let weak = Arc::downgrade(&self.0);
        let watch = state.watch;
        state.watches = roots
            .into_iter()
            .map(|root| {
                let weak = weak.clone();
                let watcher = watch(root.clone(), Box::new(move |t| changed(&weak, t)));
                (root, watcher)
            })
            .collect();
    }
}

fn watchers(regs: &Registrations) -> impl Iterator<Item = &Watcher> {
    regs.values().flatten()
}

fn parse_watcher(item: &Value, state: &mut State) -> Option<Watcher> {
    let kind = item["kind"].as_u64().unwrap_or(ALL.into()) as u8;
    let (base, pattern) = match item.get("globPattern")? {
        Value::String(pattern) => (state.workspace_root.clone(), pattern.to_owned()),
        Value::Object(relative) => (
            canonical_or(&uri_to_path(relative.get("baseUri")?.as_str()?)),
            relative.get("pattern")?.as_str()?.to_owned(),
        ),
        _ => return None,
    };
    if !base.starts_with(&state.project_root) {
        if !state.outside_logged {
            state.outside_logged = true;
            tracing::debug!(server = %state.label, path = %base.display(),
                "file watcher outside the project is not watched");
        }
        return None;
    }
    let mut glob = GlobBuilder::new(pattern.trim_start_matches("./"));
    let glob = glob.literal_separator(true).build().ok()?.compile_matcher();
    Some(Watcher { base, glob, kind })
}

fn canonical_or(path: &Path) -> PathBuf {
    vfs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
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

fn changed(weak: &Weak<Mutex<State>>, touched: &Touched) {
    let Some(shared) = weak.upgrade() else {
        return;
    };
    let (connection, label, changes) = {
        let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let changes: Vec<Value> = state
            .changes(touched)
            .into_iter()
            .map(|(path, kind)| json!({ "uri": path_to_uri(&path), "type": kind }))
            .collect();
        (state.connection.clone(), state.label.clone(), changes)
    };
    if !changes.is_empty() {
        if let Err(error) = connection.notify(METHOD, json!({ "changes": changes })) {
            tracing::debug!(server = %label, %error, "could not send watched file changes");
        }
    }
}

impl State {
    fn changes(&mut self, touched: &Touched) -> Vec<(PathBuf, u8)> {
        let mut paths: BTreeSet<PathBuf> = self.snapshot.keys().cloned().collect();
        match touched {
            Touched::All => {
                for root in self.watches.keys() {
                    paths.extend(files_under(root));
                }
            }
            Touched::These(touched) => {
                for path in touched {
                    if vfs::metadata(path).is_ok_and(|meta| meta.is_dir) {
                        paths.extend(files_under(path));
                    } else {
                        paths.insert(path.clone());
                    }
                }
            }
        }
        let mut changes = Vec::new();
        for path in paths {
            let matching: Vec<&Watcher> =
                watchers(&self.regs).filter(|w| w.matches(&path)).collect();
            if matching.is_empty() {
                continue;
            }
            let before = self.snapshot.get(&path).copied();
            let after = stamp(&path);
            if before == after {
                continue;
            }
            let (kind_bit, change_type) = match (before, after) {
                (None, Some(_)) => (CREATE, 1),
                (Some(_), Some(_)) => (CHANGE, 2),
                _ => (DELETE, 3),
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
