//! The folder downloaded servers are installed in.
//!
//! ```text
//! <tools>/<name>/
//!     .lock                  held while anything below changes
//!     state.json             repository, current and previous version, seen hashes, last check
//!     <version>/             the unpacked download
//!         ~asked             when a server last started from it
//!     <version>.partial/     an install in progress
//! ```
//!
//! A version folder is never changed after it is in place, `~asked` aside, so a
//! newer version never replaces a running program.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use engine_fs::providers::{try_lock_file, LocalFsProvider};
use engine_fs::FsProvider as _;
use pulsar_download::{FetchError, MAX_DOWNLOAD_BYTES};
use serde::{Deserialize, Serialize};

use super::{is_version, NoOffer, Offer, ReleaseSource};

const LOCK: &str = ".lock";
const STATE: &str = "state.json";
const ASKED: &str = "~asked";
const PARTIAL: &str = ".partial";

/// A version nobody has started from this long is removed.
const UNUSED_SECONDS: i64 = 30 * 24 * 60 * 60;
/// How often GitHub is asked, and how soon again after it could not be.
const CHECK_SECONDS: i64 = 24 * 60 * 60;
const RETRY_SECONDS: i64 = 60 * 60;
/// How many hashes are remembered.
const SEEN: usize = 64;
/// How long a new program may take to say its version.
const PROBE_LIMIT: Duration = Duration::from_secs(60);

/// What is remembered of one server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The `owner/repository` the versions came from.
    pub repository: String,
    pub current: Option<String>,
    pub previous: Option<String>,
    pub seen: Vec<Seen>,
    /// When GitHub was last asked (Unix seconds).
    pub checked_at: Option<i64>,
    pub check_failed: bool,
    /// What the last check found, and why it found nothing.
    pub offer: Option<Offer>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub version: String,
    pub sha256: String,
}

impl State {
    /// Whether GitHub should be asked at `now`.
    pub fn check_due(&self, now: i64) -> bool {
        let every = if self.check_failed {
            RETRY_SECONDS
        } else {
            CHECK_SECONDS
        };
        // A time in the future is a clock that was wrong.
        self.checked_at
            .is_none_or(|at| now < at || now - at >= every)
    }

    fn lists(&self, version: &str) -> bool {
        self.seen.iter().any(|seen| seen.version == version)
    }

    fn is_of(&self, source: &ReleaseSource) -> bool {
        self.repository.is_empty()
            || self
                .repository
                .eq_ignore_ascii_case(&source.download.github)
    }
}

/// An installed version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub program: PathBuf,
}

/// What an install does outside the tools folder.
pub struct Tools<'a> {
    /// The body of an address, saying how many bytes have arrived.
    pub fetch: &'a dyn Fn(&str, &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError>,
    /// Whether a program starts, given its environment ([`runs_version`]).
    pub probe: &'a dyn Fn(&Path, &BTreeMap<String, String>) -> Result<(), String>,
}

/// The tools folder, or one a test made.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The person's, which every project and Pulsar install shares.
    pub fn user() -> Self {
        Self::new(pulsar_install_layout::tools_dir())
    }

    /// Where `source` is installed.
    pub fn folder(&self, source: &ReleaseSource) -> PathBuf {
        self.root.join(&source.name)
    }

    /// What is remembered of `source`; a damaged file counts as nothing.
    pub fn state(&self, source: &ReleaseSource) -> State {
        let path = self.folder(source).join(STATE);
        let disk = LocalFsProvider::new();
        if !disk.exists(&path).unwrap_or(false) {
            return State::default();
        }
        disk.read_file(&path)
            .map_err(|e| format!("{e:#}"))
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
            .unwrap_or_else(|error| {
                tracing::warn!(
                    "{} is damaged, so its installed versions and seen hashes are forgotten: {error}",
                    path.display()
                );
                State::default()
            })
    }

    fn write_state(&self, source: &ReleaseSource, state: &State) -> Result<(), String> {
        let path = self.folder(source).join(STATE);
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
        LocalFsProvider::new()
            .write_file_atomically(&path, &bytes)
            .map_err(|e| format!("could not write {}: {e:#}", path.display()))
    }

    /// The current version, when its program is there.
    pub fn installed(&self, source: &ReleaseSource) -> Option<Installed> {
        let state = self.state(source);
        if !state.is_of(source) {
            return None;
        }
        self.installed_version(source, &state.current?)
    }

    /// `version`, when its program is there.
    pub fn installed_version(&self, source: &ReleaseSource, version: &str) -> Option<Installed> {
        if !is_version(version) {
            return None;
        }
        let program = only_program(&self.folder(source).join(version), &source.program_file())?;
        Some(Installed {
            version: version.to_string(),
            program,
        })
    }

    /// Whether any version installed from `source` is on the disk.
    pub fn has_versions(&self, source: &ReleaseSource) -> bool {
        !self.listed(source).is_empty()
    }

    /// The version folders the state lists, when it is of `source`: nothing
    /// else in the folder is ever removed.
    fn listed(&self, source: &ReleaseSource) -> Vec<String> {
        let state = self.state(source);
        if !state.is_of(source) {
            return Vec::new();
        }
        let mut folders = version_folders(&self.folder(source));
        folders.retain(|version| state.lists(version));
        folders
    }

    /// The folder's lock; `None` while another process holds it.
    fn lock(&self, source: &ReleaseSource) -> Result<Option<std::fs::File>, String> {
        let folder = self.folder(source);
        LocalFsProvider::new()
            .create_dir_all(&folder)
            .map_err(|e| format!("could not create {}: {e:#}", folder.display()))?;
        try_lock_file(&folder.join(LOCK))
            .map_err(|e| format!("could not lock {}: {e}", folder.display()))
    }

    /// Remember what a check at `now` found. A check that could not ask keeps
    /// what the one before it found. Skipped while an install holds the folder.
    pub fn record_check(
        &self,
        source: &ReleaseSource,
        found: &Result<Offer, NoOffer>,
        now: i64,
    ) -> Result<(), String> {
        let Some(_lock) = self.lock(source)? else {
            return Ok(());
        };
        let mut state = self.state(source);
        state.checked_at = Some(now);
        // Only an install binds the name to a repository.
        if !state.is_of(source) {
            state.check_failed = false;
            state.offer = None;
            state.reason = Some(format!(
                "{} was installed from {}.",
                source.name, state.repository
            ));
            return self.write_state(source, &state);
        }
        state.check_failed = matches!(found, Err(NoOffer::Fetch(_)));
        match found {
            Ok(offer) => {
                state.offer = Some(offer.clone());
                state.reason = None;
            }
            Err(reason) => {
                if !state.check_failed {
                    state.offer = None;
                }
                state.reason = Some(reason.to_string());
            }
        }
        self.write_state(source, &state)
    }

    /// Download, check, unpack and switch to what `offer` describes: what the
    /// person approved. `keep` is a version a project asks for, which is not
    /// removed. A failure leaves the current version as it was.
    pub fn install(
        &self,
        source: &ReleaseSource,
        offer: &Offer,
        keep: Option<&str>,
        now: i64,
        tools: &Tools,
        report: &mut dyn FnMut(&str, Option<f32>),
    ) -> Result<Installed, String> {
        let github = &source.download.github;
        if !is_version(&offer.version) {
            return Err(format!("{:?} is not a version", offer.version));
        }
        if !pulsar_download::github::is_asset_url(github, &offer.url) {
            return Err(format!(
                "refusing {}: it is not a release file of {github}",
                offer.url
            ));
        }
        if offer.size > MAX_DOWNLOAD_BYTES {
            return Err(format!("{} is too large to download", offer.asset));
        }
        // A check takes the lock for a moment, so wait a little for it.
        let mut lock = self.lock(source)?;
        for _ in 0..20 {
            if lock.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            lock = self.lock(source)?;
        }
        let Some(_lock) = lock else {
            return Err(format!("another install of {} is running", source.name));
        };
        let mut state = self.state(source);
        if !state.is_of(source) {
            let error = format!(
                "{} was installed from {}, and this plugin names {github}; nothing was installed. \
                 To install from there, delete {}",
                source.name,
                state.repository,
                self.folder(source).display()
            );
            tracing::warn!("{error}");
            return Err(error);
        }
        let folder = self.folder(source);
        remove_partials(&folder);
        if let Some(seen) = state.seen.iter().find(|s| s.version == offer.version) {
            if !seen.sha256.eq_ignore_ascii_case(&offer.sha256) {
                let error = format!(
                    "the file of {} {} has changed since it was last seen: it was {}, and is now {}; nothing was installed",
                    source.name, offer.version, seen.sha256, offer.sha256
                );
                tracing::warn!("{error}");
                return Err(error);
            }
        }

        let installed = match self.installed_version(source, &offer.version) {
            Some(installed) => installed,
            None => self.fetch_and_place(source, offer, tools, report)?,
        };

        if state.current.as_deref() != Some(offer.version.as_str()) {
            state.previous = state.current.take();
        }
        state.repository = github.clone();
        state.current = Some(offer.version.clone());
        state.seen.retain(|s| s.version != offer.version);
        state.seen.push(Seen {
            version: offer.version.clone(),
            sha256: offer.sha256.clone(),
        });
        let extra = state.seen.len().saturating_sub(SEEN);
        state.seen.drain(..extra);
        self.write_state(source, &state)?;
        prune(&folder, &source.program_file(), &state, keep, now);
        Ok(installed)
    }

    /// The part of [`Store::install`] that makes the version's folder.
    fn fetch_and_place(
        &self,
        source: &ReleaseSource,
        offer: &Offer,
        tools: &Tools,
        report: &mut dyn FnMut(&str, Option<f32>),
    ) -> Result<Installed, String> {
        let what = format!("{} {}", source.name, offer.version);
        let downloading = format!("Downloading {what}...");
        report(&downloading, Some(0.0));
        let mut shown = 0;
        let mut received = |bytes: u64| {
            let percent = (bytes.saturating_mul(100) / offer.size.max(1)).min(100);
            if percent != shown {
                shown = percent;
                report(&downloading, Some(percent as f32 / 100.0));
            }
        };
        let bytes = pulsar_download::with_retry(
            || (tools.fetch)(&offer.url, &mut received),
            std::thread::sleep,
        )
        .map_err(|e| e.describe(&offer.url))?;
        report(&format!("Checking {what}..."), None);
        pulsar_download::verify(&bytes, offer.size, &offer.sha256)?;

        let disk = LocalFsProvider::new();
        let folder = self.folder(source);
        let partial = folder.join(format!("{}{PARTIAL}", offer.version));
        let program_file = source.program_file();
        let placed = (|| {
            report(&format!("Unpacking {what}..."), None);
            pulsar_download::unpack::unpack(&bytes, &offer.asset, &partial, &program_file)?;
            // An archive does not say for itself when it was last used.
            let _ = disk.delete_path(&partial.join(ASKED));
            let program = only_program(&partial, &program_file)
                .ok_or_else(|| format!("the download does not hold exactly one {program_file}"))?;
            report(&format!("Trying {what}..."), None);
            (tools.probe)(&program, &source.env)?;
            let relative = program
                .strip_prefix(&partial)
                .map_err(|e| e.to_string())?
                .to_path_buf();
            let dest = folder.join(&offer.version);
            // Left without its program, by an antivirus for instance.
            if disk.exists(&dest).unwrap_or(false) {
                disk.delete_path(&dest)
                    .map_err(|e| format!("could not remove {}: {e:#}", dest.display()))?;
            }
            rename_patiently(&disk, &partial, &dest)?;
            Ok(Installed {
                version: offer.version.clone(),
                program: dest.join(relative),
            })
        })();
        if placed.is_err() {
            let _ = disk.delete_path(&partial);
        }
        placed
    }

    /// Note that a server started from `program`, if it is one of these.
    pub fn note_started(&self, program: &Path, now: i64) {
        let Ok(inside) = program.strip_prefix(&self.root) else {
            return;
        };
        let mut parts = inside.components();
        let (Some(name), Some(version), Some(_)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        let folder = self.root.join(name).join(version);
        if let Err(error) =
            LocalFsProvider::new().write_file(&folder.join(ASKED), now.to_string().as_bytes())
        {
            tracing::warn!(
                "could not note a start from {}: {error:#}",
                folder.display()
            );
        }
    }

    /// Remove every version no server is running, and say how many stayed.
    pub fn remove_all(&self, source: &ReleaseSource) -> Result<usize, String> {
        let Some(_lock) = self.lock(source)? else {
            return Err(format!("an install of {} is running", source.name));
        };
        let folder = self.folder(source);
        remove_partials(&folder);
        let kept = self
            .listed(source)
            .into_iter()
            .filter(|version| !remove_version(&folder.join(version), &source.program_file()))
            .count();
        let mut state = self.state(source);
        let gone = |version: &String| {
            !LocalFsProvider::new()
                .exists(&folder.join(version))
                .unwrap_or(true)
        };
        state.current = state.current.filter(|v| !gone(v));
        state.previous = state.previous.filter(|v| !gone(v));
        self.write_state(source, &state)?;
        Ok(kept)
    }

    /// Remove what interrupted installs left, in every folder no install holds.
    /// Only folders this made are touched: they have a lock file.
    pub fn clean_partials(&self) {
        let disk = LocalFsProvider::new();
        let Ok(entries) = disk.list_dir(&self.root) else {
            return;
        };
        for entry in entries.into_iter().filter(|entry| entry.is_dir) {
            let folder = self.root.join(entry.name);
            let lock = folder.join(LOCK);
            if !disk.exists(&lock).unwrap_or(false) {
                continue;
            }
            if let Ok(Some(_lock)) = try_lock_file(&lock) {
                remove_partials(&folder);
            }
        }
    }
}

/// Remove the versions that are neither current, previous, `keep`, nor started
/// from in the last 30 days. One with no note gets one, so that it has 30 days.
fn prune(folder: &Path, program_file: &str, state: &State, keep: Option<&str>, now: i64) {
    let disk = LocalFsProvider::new();
    for version in version_folders(folder) {
        let wanted = [state.current.as_deref(), state.previous.as_deref(), keep]
            .contains(&Some(version.as_str()));
        if wanted || !state.lists(&version) {
            continue;
        }
        let dir = folder.join(&version);
        let asked = disk
            .read_file(&dir.join(ASKED))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| text.trim().parse::<i64>().ok());
        match asked {
            None => {
                let _ = disk.write_file(&dir.join(ASKED), now.to_string().as_bytes());
            }
            Some(at) if now - at >= UNUSED_SECONDS => {
                remove_version(&dir, program_file);
            }
            Some(_) => {}
        }
    }
}

/// Remove a version, its program first: Windows refuses to delete a running
/// one, and then the folder stays whole. Whether it is gone.
fn remove_version(dir: &Path, program_file: &str) -> bool {
    let disk = LocalFsProvider::new();
    for program in programs(dir, program_file) {
        if disk.delete_path(&program).is_err() {
            return false;
        }
    }
    disk.delete_path(dir).is_ok()
}

fn version_folders(folder: &Path) -> Vec<String> {
    LocalFsProvider::new()
        .list_dir(folder)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.is_dir && is_version(&entry.name))
        .map(|entry| entry.name)
        .collect()
}

fn remove_partials(folder: &Path) {
    let disk = LocalFsProvider::new();
    for entry in disk.list_dir(folder).unwrap_or_default() {
        if entry.is_dir && entry.name.ends_with(PARTIAL) {
            if let Err(error) = disk.delete_path(&folder.join(&entry.name)) {
                tracing::warn!("could not remove an unfinished install: {error:#}");
            }
        }
    }
}

/// Every file called `program_file` under `dir`.
fn programs(dir: &Path, program_file: &str) -> Vec<PathBuf> {
    let disk = LocalFsProvider::new();
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in disk.list_dir(&folder).unwrap_or_default() {
            let path = folder.join(&entry.name);
            if entry.is_dir {
                folders.push(path);
            } else if entry.name == program_file {
                found.push(path);
            }
        }
    }
    found
}

fn only_program(dir: &Path, program_file: &str) -> Option<PathBuf> {
    let mut found = programs(dir, program_file);
    (found.len() == 1).then(|| found.remove(0))
}

/// An antivirus can hold a folder just written for a moment.
fn rename_patiently(disk: &LocalFsProvider, from: &Path, to: &Path) -> Result<(), String> {
    let mut tries = 0;
    loop {
        match disk.rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if tries < 5 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(error) => return Err(format!("could not move the install into place: {error:#}")),
        }
    }
}

/// Run `program --version` with `env`, for at most a minute.
pub fn runs_version(program: &Path, env: &BTreeMap<String, String>) -> Result<(), String> {
    let failed = |why: &str| format!("{} does not start: {why}", program.display());
    let mut command = Command::new(program);
    command
        .arg("--version")
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // A program must not pick up files from wherever the editor is.
    if let Some(folder) = program.parent().filter(|p| !p.as_os_str().is_empty()) {
        command.current_dir(folder);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // A console window must never flash.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| failed(&e.to_string()))?;
    let said = child.stderr.take().map(drain);
    let deadline = Instant::now() + PROBE_LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(&match result {
                    Err(error) => error.to_string(),
                    Ok(_) => "it did not answer `--version` in time".to_string(),
                }));
            }
        }
    };
    if status.success() {
        return Ok(());
    }
    let said = said
        .and_then(|said| said.recv_timeout(Duration::from_secs(1)).ok())
        .unwrap_or_default();
    let said = String::from_utf8_lossy(&said);
    Err(failed(&format!("{status} {}", said.trim())))
}

/// Read all of `stderr` while the program runs, so that it never waits on a
/// full pipe, and send the first 2 KB.
fn drain(mut stderr: std::process::ChildStderr) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spec = editor_task_queue::ThreadSpec::new(
        "server version check",
        editor_task_queue::ThreadRole::Io,
    )
    .owner("pulsar_language");
    let _ = editor_task_queue::spawn_thread(spec, move || {
        let mut said = Vec::new();
        let _ = (&mut stderr).take(2048).read_to_end(&mut said);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        let _ = tx.send(said);
    });
    rx
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
