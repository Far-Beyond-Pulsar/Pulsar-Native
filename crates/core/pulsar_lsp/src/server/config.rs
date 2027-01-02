//! A server watches only its own root's language configuration files.

use super::Msg;
use crate::error::FileAction;
use crate::{LspError, Result};
use engine_fs::virtual_fs as vfs;
use engine_fs::watchers::{watch_file_boxed, FileWatch, WatchFile};
use parking_lot::{Mutex, MutexGuard};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The contents of one launch's watched files as the server knows them.
#[derive(Clone)]
pub(super) struct Baseline(Arc<State>);

struct State {
    files: Mutex<HashMap<PathBuf, Watched>>,
    preparing: AtomicUsize,
    /// The host's watcher: this code may be a plugin library's copy.
    watch: WatchFile,
}

impl Default for Baseline {
    fn default() -> Self {
        Self::new(watch_file_boxed)
    }
}

struct Watched {
    fingerprint: Option<u64>,
    tx: flume::Sender<Msg>,
}

impl Baseline {
    pub(super) fn new(watch: WatchFile) -> Self {
        Self(Arc::new(State {
            files: Default::default(),
            preparing: Default::default(),
            watch,
        }))
    }

    fn files(&self) -> MutexGuard<'_, HashMap<PathBuf, Watched>> {
        self.0.files.lock()
    }

    /// Run the engine's own workspace preparation on a live server: what it
    /// writes is not an edit that restarts the server. A change made before
    /// it is still reported. Reads and writes the disk: call it on a worker.
    pub(super) fn absorb(&self, prepare: impl FnOnce()) {
        self.0.preparing.fetch_add(1, Ordering::SeqCst);
        let unchanged: Vec<PathBuf> = self
            .files()
            .iter()
            .filter(|(path, seen)| fingerprint(path).is_ok_and(|now| now == seen.fingerprint))
            .map(|(path, _)| path.clone())
            .collect();
        prepare();
        for (path, seen) in self.files().iter_mut() {
            let Ok(now) = fingerprint(path) else {
                continue;
            };
            if unchanged.contains(path) {
                seen.fingerprint = now;
            } else if now != seen.fingerprint {
                let _ = seen.tx.send(Msg::ConfigChanged);
            }
        }
        self.0.preparing.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(super) fn watch(
    root: &Path,
    files: &[&str],
    tx: &flume::Sender<Msg>,
    baseline: &Baseline,
) -> Vec<FileWatch> {
    if files.is_empty() || vfs::is_remote() {
        return Vec::new();
    }
    let root = vfs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    files
        .iter()
        .map(|file| {
            let path = root.join(file);
            let changed = observe(&path, tx.clone(), baseline.clone());
            (baseline.0.watch)(path, Box::new(changed))
        })
        .collect()
}

fn observe(
    path: &Path,
    tx: flume::Sender<Msg>,
    baseline: Baseline,
) -> impl Fn() + Send + Sync + 'static {
    let path = path.to_owned();
    if let Ok(fingerprint) = fingerprint(&path) {
        let watched = Watched {
            fingerprint,
            tx: tx.clone(),
        };
        baseline.files().insert(path.clone(), watched);
    }
    move || {
        // The preparation in flight compares the files when it is done.
        if baseline.0.preparing.load(Ordering::SeqCst) > 0 {
            return;
        }
        match fingerprint(&path) {
            Ok(current) => {
                let seen = baseline.files().get(&path).map(|seen| seen.fingerprint);
                if seen != Some(current) {
                    let _ = tx.send(Msg::ConfigChanged);
                }
            }
            Err(error) => {
                tracing::warn!(file = %path.display(), error = %error.chain(), "Cannot read server configuration")
            }
        }
    }
}

/// Compare bytes, including same-length replacements. Both reads run on
/// workers. A missing file differs from an empty one.
fn fingerprint(path: &Path) -> Result<Option<u64>> {
    let mut file = match vfs::open_read(path) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None)
        }
        Err(error) => {
            return Err(LspError::file(FileAction::Read, path, error));
        }
    };
    let mut hash = DefaultHasher::new();
    let mut block = [0; 8192];
    loop {
        let n = file
            .read(&mut block)
            .map_err(|source| LspError::file(FileAction::Read, path, source))?;
        if n == 0 {
            return Ok(Some(hash.finish()));
        }
        hash.write(&block[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::LanguageServer;
    use crate::DiagnosticsStore;
    use engine_fs::{FsProvider, LocalFsProvider};
    use gpui::AppContext as _;
    use pulsar_language::{LanguageRegistry, ServerSettings};

    #[gpui::test]
    fn a_config_burst_only_restarts_its_root_and_coalesces_with_launch_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (language, spec) = LanguageRegistry::current()
            .server_for_path(Path::new("/p/doc.tl"))
            .expect("registered service test language");
        let diagnostics = cx.new(|_| DiagnosticsStore::new());
        let server = |root: &str| {
            LanguageServer::new(
                language,
                spec,
                root.into(),
                "/p".into(),
                ServerSettings::default(),
                diagnostics.clone(),
            )
        };
        let one = cx.new(|_| server("/p/one"));
        let two = cx.new(|_| server("/p/two"));
        one.update(cx, |one, cx| {
            one.on_message(one.generation, Msg::ConfigChanged, cx);
            one.on_message(one.generation, Msg::ConfigChanged, cx);
            assert!(one.apply_settings(ServerSettings::default()));
            assert!(!one.apply_settings(ServerSettings::default()));
            one.on_message(one.generation, Msg::ConfigChanged, cx);
            let launch = ServerSettings {
                args: vec!["--new".into()],
                ..ServerSettings::default()
            };
            assert!(one.apply_settings(launch.clone()));
            one.on_message(one.generation + 1, Msg::ConfigChanged, cx);
            assert!(!one.apply_settings(launch));
        });
        two.update(cx, |two, _| {
            assert!(!two.apply_settings(ServerSettings::default()))
        });
    }

    #[test]
    fn delayed_preparation_events_are_ignored_but_replacements_and_removal_count() {
        let path = std::env::temp_dir().join(format!("server-config-{}.tl", std::process::id()));
        let (tx, rx) = flume::unbounded();
        let disk = LocalFsProvider::new();
        disk.write_file(&path, b"old").unwrap();
        let changed = observe(&path, tx.clone(), Baseline::default());
        disk.write_file_atomically(&path, b"old").unwrap();
        changed();
        assert!(rx.is_empty());
        disk.write_file_atomically(&path, b"new").unwrap();
        changed();
        assert!(matches!(rx.try_recv(), Ok(Msg::ConfigChanged)));
        let restarted = observe(&path, tx, Baseline::default());
        disk.delete_path(&path).unwrap();
        restarted();
        assert!(matches!(rx.try_recv(), Ok(Msg::ConfigChanged)));
    }

    #[test]
    fn preparation_writes_are_absorbed_but_earlier_edits_are_reported() {
        let path = std::env::temp_dir().join(format!("server-absorb-{}.tl", std::process::id()));
        let (tx, rx) = flume::unbounded();
        let disk = LocalFsProvider::new();
        disk.write_file(&path, b"old").unwrap();
        let baseline = Baseline::default();
        let changed = observe(&path, tx, baseline.clone());

        baseline.absorb(|| {
            disk.write_file_atomically(&path, b"generated").unwrap();
            changed();
        });
        changed();
        assert!(rx.is_empty(), "the engine's own write restarts nothing");

        disk.write_file_atomically(&path, b"edited").unwrap();
        baseline.absorb(changed);
        assert!(matches!(rx.try_recv(), Ok(Msg::ConfigChanged)));
        disk.delete_path(&path).unwrap();
    }

    #[test]
    fn files_are_watched_through_the_watcher_the_server_was_given() {
        static ASKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
        fn host(path: PathBuf, callback: Box<dyn Fn() + Send + Sync>) -> FileWatch {
            ASKED.lock().push(path.clone());
            watch_file_boxed(path, callback)
        }
        let (tx, _rx) = flume::unbounded();
        let watches = watch(
            &std::env::temp_dir(),
            &["a.toml"],
            &tx,
            &Baseline::new(host),
        );
        assert_eq!(watches.len(), 1);
        assert!(ASKED.lock()[0].ends_with("a.toml"));
    }
}
