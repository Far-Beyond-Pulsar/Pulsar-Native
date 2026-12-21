//! A server watches only its own root's language configuration files.

use super::Msg;
use engine_fs::virtual_fs as vfs;
use engine_fs::watchers::{watch_file, FileWatch};
use std::hash::{DefaultHasher, Hasher};
use std::io::Read;
use std::path::Path;

pub(super) fn watch(root: &Path, files: &[&str], tx: &flume::Sender<Msg>) -> Vec<FileWatch> {
    if files.is_empty() || vfs::is_remote() {
        return Vec::new();
    }
    let root = vfs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    files
        .iter()
        .map(|file| {
            let path = root.join(file);
            let changed = observe(&path, tx.clone());
            watch_file(path, changed)
        })
        .collect()
}

fn observe(path: &Path, tx: flume::Sender<Msg>) -> impl Fn() + Send + Sync + 'static {
    let path = path.to_owned();
    let baseline = fingerprint(&path).ok();
    move || match fingerprint(&path) {
        Ok(current) if baseline != Some(current) => {
            let _ = tx.send(Msg::ConfigChanged);
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "Cannot read server configuration")
        }
    }
}

/// Compare bytes, including same-length replacements. Both reads run on
/// workers. A missing file differs from an empty one.
fn fingerprint(path: &Path) -> anyhow::Result<Option<u64>> {
    let mut file = match vfs::open_read(path) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    let mut hash = DefaultHasher::new();
    let mut block = [0; 8192];
    loop {
        let n = file.read(&mut block)?;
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
        let changed = observe(&path, tx.clone());
        disk.write_file_atomically(&path, b"old").unwrap();
        changed();
        assert!(rx.is_empty());
        disk.write_file_atomically(&path, b"new").unwrap();
        changed();
        assert!(matches!(rx.try_recv(), Ok(Msg::ConfigChanged)));
        let restarted = observe(&path, tx);
        disk.delete_path(&path).unwrap();
        restarted();
        assert!(matches!(rx.try_recv(), Ok(Msg::ConfigChanged)));
    }
}
