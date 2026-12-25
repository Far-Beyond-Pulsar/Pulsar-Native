//! The files of someone else's that plugins need
//! ([`pulsar_plugins::External`]) on this machine: whether the user accepted
//! their license, their download and where they are.
//!
//! Nothing is downloaded before the user accepted the license, which is shown
//! as its owner publishes it ([`ExternalStore::license`]) and remembered by its
//! hash: other terms are asked about again. The files come from the owner's
//! own address, and one that is not exactly what the plugin pins is refused.
//! They are kept in the user's app data, never in a project, so a project
//! copied or committed does not pass them on:
//!
//! ```text
//! <app data>/external/accepted.json
//! <app data>/external/<plugin>/<external>/<version>/<path>
//! ```
//!
//! This crate does no networking: the caller gives a [`Fetch`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use pulsar_plugins::{External, ExternalFile, PluginDescriptor};
use serde::{Deserialize, Serialize};

use crate::descriptor::ProjectDescriptor;
use crate::local_plugins::{self, TrustStore};
use crate::{hash, paths};

/// Changes with what is accepted and downloaded, for a view that shows it.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

static REVISION: AtomicU64 = AtomicU64::new(0);

/// This machine's system, as [`ExternalFile::os`] names it.
pub const HOST: &str = std::env::consts::OS;

/// Where a shipped game keeps the terms of others' files, beside its program.
pub const LICENSES: &str = "Licenses";

/// What the project's game has beside its program on `os` for the project's own
/// plugins: files no build makes, each with its path there.
pub fn beside_game(project_root: &Path, trust: &TrustStore, os: &str) -> Vec<(PathBuf, String)> {
    // A project whose descriptor does not read is not built.
    let Ok(project) = ProjectDescriptor::read(project_root) else {
        return Vec::new();
    };
    let store = trust.external();
    local_plugins::in_game(project_root, &project.plugins, trust)
        .iter()
        .flat_map(|plugin| {
            let folder = paths::join(project_root, &plugin.dir);
            store.shipped(&plugin.descriptor, &folder, os)
        })
        .collect()
}

/// Gets what is at an address.
pub trait Fetch {
    /// All of it, or an error when it is longer than `limit` bytes. `progress`
    /// is told how much has arrived; it answers whether to go on.
    fn get(
        &self,
        url: &str,
        limit: u64,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<Vec<u8>, String>;
}

/// How an external stands on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The user has not accepted its license.
    NeedsLicense,
    /// Accepted, with this many bytes still to download.
    NeedsFiles(u64),
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Accepted {
    plugin: String,
    external: String,
    version: String,
    /// Of the license's text.
    license: String,
    /// Seconds since 1970.
    at: u64,
}

impl Accepted {
    fn is_for(&self, plugin: &str, external: &External) -> bool {
        self.plugin == plugin
            && self.external == external.id
            && self.version == external.version
            && self.license == external.license.sha256
    }
}

#[derive(Clone, Debug)]
pub struct ExternalStore {
    root: PathBuf,
}

impl ExternalStore {
    /// The user's.
    pub fn user() -> Self {
        Self::at(pulsar_install_layout::external_dir())
    }

    /// One kept in the folder `root`.
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }

    /// The folder of `external`'s files.
    pub fn dir(&self, plugin: &str, external: &External) -> PathBuf {
        self.root
            .join(plugin)
            .join(&external.id)
            .join(&external.version)
    }

    pub fn state(&self, plugin: &str, external: &External, os: &str) -> State {
        if !self.accepted().iter().any(|a| a.is_for(plugin, external)) {
            return State::NeedsLicense;
        }
        match self
            .missing(plugin, external, os)
            .map(|file| file.size)
            .sum()
        {
            0 => State::Ready,
            bytes => State::NeedsFiles(bytes),
        }
    }

    /// Why `plugin` cannot be built here for lack of its externals, if so.
    pub fn lacking(&self, plugin: &PluginDescriptor, os: &str) -> Option<String> {
        plugin.external.iter().find_map(|external| {
            let what = match self.state(&plugin.id, external, os) {
                State::Ready => return None,
                State::NeedsLicense => "you have not accepted its license",
                State::NeedsFiles(_) => "it is not downloaded",
            };
            Some(format!(
                "it needs {} {} by {}, and {what}. Get it in the Extensions window",
                external.name, external.version, external.vendor
            ))
        })
    }

    /// The license's text, from its owner.
    pub fn license(&self, external: &External, fetch: &dyn Fetch) -> Result<String, String> {
        let bytes = verified(external, &external.license, fetch, &mut |_| true)?;
        String::from_utf8(bytes)
            .map_err(|_| format!("the license of {} is not text", external.name))
    }

    /// Remember that the user accepted `external`'s license, having read it.
    pub fn accept(&self, plugin: &str, external: &External) -> Result<(), String> {
        let mut accepted = self.accepted();
        accepted.retain(|a| !a.is_for(plugin, external));
        accepted.push(Accepted {
            plugin: plugin.to_owned(),
            external: external.id.clone(),
            version: external.version.clone(),
            license: external.license.sha256.clone(),
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
        });
        let bytes = serde_json::to_vec_pretty(&accepted).map_err(|error| error.to_string())?;
        write(&self.accepted_file(), &bytes)
    }

    /// Download the files `os` still lacks, and the license beside them.
    /// `progress` is told how many bytes of how many are here; it answers
    /// whether to go on. What was finished stays, so another call continues.
    pub fn download(
        &self,
        plugin: &str,
        external: &External,
        os: &str,
        fetch: &dyn Fetch,
        progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Result<(), String> {
        let State::NeedsFiles(total) = self.state(plugin, external, os) else {
            return match self.state(plugin, external, os) {
                State::Ready => Ok(()),
                _ => Err(format!("the license of {} is not accepted", external.name)),
            };
        };
        let dir = self.dir(plugin, external);
        let mut done = 0;
        for file in self.missing(plugin, external, os).collect::<Vec<_>>() {
            let bytes = verified(external, file, fetch, &mut |got| {
                progress(done + got.min(file.size), total)
            })?;
            write(&dir.join(&file.path), &bytes)?;
            done += file.size;
        }
        Ok(())
    }

    /// What a game with `plugin`, whose folder is `folder`, has beside its
    /// program on `os`, each file with its path there: the files the plugin
    /// ships and, with them, the terms they come under. Nothing without files.
    fn shipped(
        &self,
        plugin: &PluginDescriptor,
        folder: &Path,
        os: &str,
    ) -> Vec<(PathBuf, String)> {
        let mut shipped = Vec::new();
        for external in &plugin.external {
            let dir = self.dir(&plugin.id, external);
            let before = shipped.len();
            for file in external.files_for(os).filter(|file| file.ship) {
                let name = file.path.rsplit('/').next().unwrap_or(&file.path);
                shipped.push((dir.join(&file.path), name.to_owned()));
            }
            if shipped.len() == before {
                continue;
            }
            let terms = format!("{LICENSES}/{}-{}", plugin.id, external.id);
            shipped.push((dir.join(&external.license.path), format!("{terms}.txt")));
            if let Some(notices) = &external.notices {
                shipped.push((folder.join(notices), format!("{terms}-notices.txt")));
            }
        }
        shipped
    }

    fn missing<'a>(
        &self,
        plugin: &str,
        external: &'a External,
        os: &'a str,
    ) -> impl Iterator<Item = &'a ExternalFile> {
        let dir = self.dir(plugin, external);
        std::iter::once(&external.license)
            .chain(external.files_for(os))
            .filter(move |file| {
                LocalFsProvider::new()
                    .metadata(&dir.join(&file.path))
                    .map_or(true, |found| found.size != file.size)
            })
    }

    fn accepted_file(&self) -> PathBuf {
        self.root.join("accepted.json")
    }

    /// An unreadable or damaged file accepts nothing.
    fn accepted(&self) -> Vec<Accepted> {
        LocalFsProvider::new()
            .read_file(&self.accepted_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

/// `file` as its owner sends it, if that is what the plugin pins.
fn verified(
    external: &External,
    file: &ExternalFile,
    fetch: &dyn Fetch,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<Vec<u8>, String> {
    let url = external.url_of(file);
    let bytes = fetch.get(&url, file.size, progress)?;
    if bytes.len() as u64 != file.size || hash::sha256_hex(&bytes) != file.sha256 {
        return Err(format!(
            "{url} is not the file the plugin was made with, so it was not kept"
        ));
    }
    Ok(bytes)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    LocalFsProvider::new()
        .write_file_atomically(path, bytes)
        .map_err(|error| format!("{}: {error:#}", path.display()))?;
    REVISION.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;

    const ID: &str = "x.sdk";
    const URL: &str = "https://x.test/1";

    /// What the owner's server has, and what was asked of it.
    struct Server {
        files: BTreeMap<&'static str, &'static str>,
        asked: RefCell<Vec<String>>,
    }

    impl Server {
        fn new() -> Self {
            Self {
                files: BTreeMap::from([
                    ("LICENSE.txt", "terms"),
                    ("include/x.h", "header"),
                    ("bin/x.dll", "library"),
                ]),
                asked: RefCell::default(),
            }
        }
    }

    impl Fetch for Server {
        fn get(
            &self,
            url: &str,
            limit: u64,
            progress: &mut dyn FnMut(u64) -> bool,
        ) -> Result<Vec<u8>, String> {
            let path = url.strip_prefix(URL).unwrap().trim_start_matches('/');
            self.asked.borrow_mut().push(path.to_owned());
            let bytes = self.files.get(path).ok_or("404")?.as_bytes().to_vec();
            if !progress(bytes.len() as u64) {
                return Err("cancelled".into());
            }
            assert!(bytes.len() as u64 <= limit);
            Ok(bytes)
        }
    }

    fn external() -> External {
        let file = |path: &str, text: &str, os: Option<&str>| ExternalFile {
            path: path.into(),
            size: text.len() as u64,
            sha256: hash::sha256_hex(text.as_bytes()),
            os: os.map(Into::into),
            ship: os.is_some(),
        };
        External {
            id: "sdk".into(),
            name: "Example SDK".into(),
            vendor: "Example".into(),
            version: "1".into(),
            url: URL.into(),
            license: file("LICENSE.txt", "terms", None),
            files: vec![
                file("include/x.h", "header", None),
                file("bin/x.dll", "library", Some("windows")),
            ],
            notices: Some("NOTICES.txt".into()),
        }
    }

    fn store() -> (tempfile::TempDir, ExternalStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ExternalStore::at(dir.path().join("external"));
        (dir, store)
    }

    #[test]
    fn nothing_is_downloaded_before_the_license_is_accepted() {
        let (_dir, store) = store();
        let (server, external) = (Server::new(), external());
        assert_eq!(store.state(ID, &external, "windows"), State::NeedsLicense);
        assert!(store
            .download(ID, &external, "windows", &server, &mut |_, _| true)
            .is_err());
        assert!(server.asked.borrow().is_empty());

        assert_eq!(store.license(&external, &server).unwrap(), "terms");
        assert_eq!(*server.asked.borrow(), ["LICENSE.txt"]);
        // Reading it is not accepting it.
        assert_eq!(store.state(ID, &external, "windows"), State::NeedsLicense);

        store.accept(ID, &external).unwrap();
        assert_eq!(store.state(ID, &external, "windows"), State::NeedsFiles(18));
        assert_eq!(store.state(ID, &external, "linux"), State::NeedsFiles(11));
        let mut told = Vec::new();
        store
            .download(ID, &external, "windows", &server, &mut |got, of| {
                told.push((got, of));
                true
            })
            .unwrap();
        assert_eq!(told, [(5, 18), (11, 18), (18, 18)]);
        assert_eq!(store.state(ID, &external, "windows"), State::Ready);
        let library = store.dir(ID, &external).join("bin/x.dll");
        assert_eq!(
            engine_fs::virtual_fs::read_file(&library).unwrap(),
            b"library"
        );
    }

    #[test]
    fn other_terms_or_another_version_are_asked_about_again() {
        let (_dir, store) = store();
        let accepted = external();
        store.accept(ID, &accepted).unwrap();
        assert_ne!(store.state(ID, &accepted, HOST), State::NeedsLicense);
        let mut terms = accepted.clone();
        terms.license.sha256 = hash::sha256_hex(b"other");
        let mut version = accepted.clone();
        version.version = "2".into();
        for changed in [&terms, &version] {
            assert_eq!(store.state(ID, changed, HOST), State::NeedsLicense);
        }
        assert_eq!(store.state("other", &accepted, HOST), State::NeedsLicense);
    }

    #[test]
    fn a_file_that_is_not_the_pinned_one_is_not_kept() {
        let (_dir, store) = store();
        let external = external();
        let mut server = Server::new();
        server.files.insert("bin/x.dll", "l1brary");
        store.accept(ID, &external).unwrap();
        let error = store
            .download(ID, &external, "windows", &server, &mut |_, _| true)
            .unwrap_err();
        assert!(error.contains("bin/x.dll"), "{error}");
        assert!(!engine_fs::virtual_fs::is_file(
            &store.dir(ID, &external).join("bin/x.dll")
        ));

        // The files that were right stay: only the wrong one is asked again.
        assert_eq!(store.state(ID, &external, "windows"), State::NeedsFiles(7));
        let server = Server::new();
        store
            .download(ID, &external, "windows", &server, &mut |_, _| true)
            .unwrap();
        assert_eq!(*server.asked.borrow(), ["bin/x.dll"]);
    }

    #[test]
    fn a_shipped_file_goes_with_its_terms_and_alone_nothing_does() {
        let (_dir, store) = store();
        let mut plugin =
            PluginDescriptor::parse("id = \"x.sdk\"\nname = \"X\"\nroot = \"x\"").unwrap();
        plugin.external = vec![external()];
        let files = store.dir(ID, &external());
        let folder = Path::new("extensions/x");
        assert_eq!(
            store.shipped(&plugin, folder, "windows"),
            [
                (files.join("bin/x.dll"), "x.dll".to_owned()),
                (files.join("LICENSE.txt"), "Licenses/x.sdk-sdk.txt".into()),
                (
                    folder.join("NOTICES.txt"),
                    "Licenses/x.sdk-sdk-notices.txt".into()
                ),
            ]
        );
        assert!(store.shipped(&plugin, folder, "linux").is_empty());
    }

    #[test]
    fn a_cancelled_download_keeps_nothing_unfinished() {
        let (_dir, store) = store();
        let external = external();
        store.accept(ID, &external).unwrap();
        assert!(store
            .download(ID, &external, "linux", &Server::new(), &mut |_, _| false)
            .is_err());
        assert_eq!(store.state(ID, &external, "linux"), State::NeedsFiles(11));
    }
}
