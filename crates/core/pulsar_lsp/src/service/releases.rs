//! Downloading servers from their releases
//! (`pulsar_language::managed`): looking for a newer one, and the download the
//! person approved.
//!
//! One server name has one check and one download at a time, whatever the
//! number of its project roots. Neither belongs to a server's session, so a
//! restart or a stop does not cancel them and a failure does not change a
//! server's status. The footer reads only what these tasks left in memory.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsar_download::{with_retry, FetchError};
use pulsar_language::managed::{
    self, find_offer, is_newer, NoOffer, Offer, Platform, ReleaseSource, Store, Tools,
};

use super::*;

/// How soon what is on the disk is read again. Whether GitHub is asked then is
/// [`managed::State::check_due`]'s choice.
const RECHECK: Duration = Duration::from_secs(60 * 60);

type Fetch = dyn Fn(&str, &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> + Send + Sync;
type Probe = dyn Fn(&Path, &BTreeMap<String, String>) -> Result<(), String> + Send + Sync;

/// What downloading uses; a test replaces it.
#[derive(Clone)]
pub(super) struct Host {
    pub store: Store,
    pub fetch: Arc<Fetch>,
    pub probe: Arc<Probe>,
    pub platform: Option<Platform>,
    pub now: fn() -> i64,
}

impl Default for Host {
    fn default() -> Self {
        Self {
            store: Store::user(),
            fetch: Arc::new(pulsar_download::try_fetch),
            probe: Arc::new(managed::runs_version),
            platform: Platform::current(),
            now: managed::now,
        }
    }
}

#[derive(Default)]
pub(super) struct Releases {
    pub host: Host,
    entries: HashMap<String, Entry>,
}

/// What the last task read.
#[derive(Clone, Debug, Default)]
struct Known {
    installed: Option<String>,
    /// An older Pulsar left a copy beside the program.
    old_copy: bool,
    has_versions: bool,
    offer: Option<Offer>,
    reason: Option<String>,
}

struct Entry {
    source: &'static ReleaseSource,
    known: Known,
    checking: bool,
    /// The last check knew a server of this name was missing.
    checked_missing: bool,
    /// The person asked to look again.
    force: bool,
    next: Option<Instant>,
    /// Counts downloads and removals, so that a check begun before one is
    /// not kept after it.
    generation: u64,
    /// What the download is doing.
    downloading: Option<String>,
    /// Why the last download or removal failed.
    failure: Option<String>,
}

impl Entry {
    fn new(source: &'static ReleaseSource) -> Self {
        Self {
            source,
            known: Known::default(),
            checking: false,
            checked_missing: false,
            force: false,
            next: None,
            generation: 0,
            downloading: None,
            failure: None,
        }
    }
}

/// What the footer shows of one server's releases.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseView {
    pub name: String,
    pub repository: String,
    /// The plugin names the release and its digest.
    pub pinned: bool,
    /// Where it is installed.
    pub folder: PathBuf,
    /// GitHub has not answered yet.
    pub checking: bool,
    /// What the download is doing, while one runs.
    pub downloading: Option<String>,
    /// A release the person can download.
    pub offer: Option<Offer>,
    /// A version is installed, so the offer updates it.
    pub update: bool,
    /// Why there is nothing to download, while nothing is installed.
    pub reason: Option<String>,
    pub failure: Option<String>,
    /// There are downloaded versions to remove.
    pub removable: bool,
}

/// Read what is installed and, when it is time, ask GitHub. Runs on a worker.
fn look(host: &Host, source: &ReleaseSource, missing: bool, force: bool) -> Known {
    let state = host.store.state(source);
    let mut known = Known {
        installed: host
            .store
            .installed(source)
            .map(|installed| installed.version),
        old_copy: source.deps_copy().is_some(),
        has_versions: host.store.has_versions(source),
        ..Known::default()
    };
    // Someone who runs a server of their own causes no requests.
    if !(missing || state.current.is_some() || known.old_copy) {
        return known;
    }
    let Some(platform) = host.platform else {
        known.reason = Some("Pulsar has no download of this server for this system.".to_string());
        return known;
    };
    let now = (host.now)();
    let repository = &source.download.github;
    let ours = |offer: &Offer| {
        pulsar_download::github::is_asset_url(repository, &offer.url)
            && source.download.allows(offer)
    };
    known.offer = state.offer.clone().filter(ours);
    known.reason = state.reason.clone();
    // An offer from a repository the plugin no longer names is asked for again.
    let stale = state.offer.as_ref().is_some_and(|offer| !ours(offer));
    if force || stale || state.check_due(now) {
        let get = |url: &str| with_retry(|| (host.fetch)(url, &mut |_| {}), std::thread::sleep);
        let found = find_offer(source, None, platform, now, &get);
        if let Err(error) = host.store.record_check(source, &found, now) {
            tracing::warn!("{error}");
        }
        match found {
            Ok(offer) => {
                known.offer = Some(offer);
                known.reason = None;
            }
            Err(why) => {
                tracing::info!("no release of {} to offer: {why}", source.name);
                if !matches!(why, NoOffer::Fetch(_)) {
                    known.offer = None;
                }
                known.reason = Some(why.to_string());
            }
        }
    }
    known
}

impl LanguageServers {
    /// Remove what downloads that were cut off left behind.
    pub fn clean_up_downloads(&self) {
        let store = self.releases.host.store.clone();
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Clean up unfinished server downloads",
                "language-server",
                editor_task_queue::TaskDuration::Short,
            ),
            move |_| {
                store.clean_partials();
                Ok(())
            },
        );
    }

    /// Look for releases of the servers that have started or were found
    /// missing. Starting a server never waits for this.
    pub(super) fn check_releases(&mut self, cx: &mut Context<Self>) {
        let mut wanted: HashMap<&'static str, (&'static ReleaseSource, bool)> = HashMap::new();
        for server in &self.servers {
            let server = server.read(cx);
            let Some(releases) = server.spec().releases else {
                continue;
            };
            let settings = server.settings();
            // A path setting always wins.
            if !settings.enabled
                || settings.path.is_some()
                || matches!(server.status(), ServerStatus::Idle | ServerStatus::Starting)
            {
                continue;
            }
            let source = releases();
            wanted.entry(&source.name).or_insert((source, false)).1 |=
                matches!(server.status(), ServerStatus::Missing(_));
        }
        for (source, missing) in wanted.into_values() {
            self.check_release(source, missing, cx);
        }
    }

    fn check_release(
        &mut self,
        source: &'static ReleaseSource,
        missing: bool,
        cx: &mut Context<Self>,
    ) {
        let host = self.releases.host.clone();
        let entry = self
            .releases
            .entries
            .entry(source.name.clone())
            .or_insert_with(|| Entry::new(source));
        let due = entry.force
            || entry.next.is_none_or(|at| Instant::now() >= at)
            || (missing && !entry.checked_missing);
        if !due || entry.checking || entry.downloading.is_some() {
            return;
        }
        let force = std::mem::take(&mut entry.force);
        entry.checking = true;
        entry.checked_missing = missing;
        entry.next = Some(Instant::now() + RECHECK);
        let generation = entry.generation;
        let (tx, rx) = flume::bounded(1);
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                format!("Check for a release of {}", source.name),
                "language-server",
                // It waits on the network, which the short pool must not.
                editor_task_queue::TaskDuration::Long,
            ),
            move |_| {
                let _ = tx.send(look(&host, source, missing, force));
                Ok(())
            },
        );
        cx.spawn(async move |this, cx| {
            let known = rx.recv_async().await.ok();
            let _ = this.update(cx, |this, cx| {
                if let Some(entry) = this.releases.entries.get_mut(&source.name) {
                    entry.checking = false;
                    if entry.generation != generation {
                        entry.next = None;
                    } else if let Some(known) = known {
                        entry.known = known;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Look again for `source` at the next tick, asking GitHub.
    pub(super) fn recheck_release(&mut self, source: &'static ReleaseSource) {
        if let Some(entry) = self.releases.entries.get_mut(&source.name) {
            entry.force = true;
        }
    }

    /// Download and install what the person approved: exactly `offer`. A no-op
    /// while a download of `name` runs. When it is done, every missing server
    /// of that name starts; running ones keep their version.
    pub fn download(&mut self, name: &str, offer: Offer, cx: &mut Context<Self>) {
        let host = self.releases.host.clone();
        let Some(entry) = self.releases.entries.get_mut(name) else {
            return;
        };
        if entry.downloading.is_some() {
            return;
        }
        let source = entry.source;
        let title = format!("Download {} {}", source.name, offer.version);
        entry.downloading = Some(format!("{title}..."));
        entry.failure = None;
        entry.generation += 1;
        let (progress_tx, progress_rx) = flume::unbounded::<String>();
        let (done_tx, done_rx) = flume::bounded(1);
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                title,
                "language-server",
                editor_task_queue::TaskDuration::Long,
            ),
            move |task| {
                let mut report = |text: &str, fraction: Option<f32>| {
                    let shown = match fraction {
                        Some(fraction) => {
                            task.report_progress(fraction, text);
                            format!("{text} {:.0}%", fraction * 100.0)
                        }
                        None => {
                            task.set_phase(text);
                            text.to_string()
                        }
                    };
                    let _ = progress_tx.send(shown);
                };
                let tools = Tools {
                    fetch: &*host.fetch,
                    probe: &*host.probe,
                };
                // The `version` setting will name the version to keep.
                let result = host
                    .store
                    .install(source, &offer, None, (host.now)(), &tools, &mut report)
                    .map(|_| None);
                let outcome = result
                    .as_ref()
                    .map(|_: &Option<String>| ())
                    .map_err(Clone::clone);
                let _ = done_tx.send((result, look(&host, source, false, false)));
                outcome
            },
        );
        cx.spawn(async move |this, cx| {
            while let Ok(text) = progress_rx.recv_async().await {
                let shown = this.update(cx, |this, cx| {
                    if let Some(entry) = this.releases.entries.get_mut(&source.name) {
                        entry.downloading = Some(text);
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            let done = done_rx.recv_async().await.ok();
            let _ = this.update(cx, |this, cx| {
                this.finish_release_task(source, done, true, cx)
            });
        })
        .detach();
        cx.notify();
    }

    /// Delete the downloaded versions no server is running.
    pub fn remove_downloads(&mut self, name: &str, cx: &mut Context<Self>) {
        let host = self.releases.host.clone();
        let Some(entry) = self.releases.entries.get_mut(name) else {
            return;
        };
        if entry.downloading.is_some() {
            return;
        }
        let source = entry.source;
        entry.downloading = Some("Removing downloaded versions...".to_string());
        entry.failure = None;
        entry.generation += 1;
        let (tx, rx) = flume::bounded(1);
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                format!("Remove downloaded versions of {}", source.name),
                "language-server",
                editor_task_queue::TaskDuration::Short,
            ),
            move |_| {
                let result = host
                    .store
                    .remove_all(source)
                    .map(|kept| (kept > 0).then(|| format!("{kept} in use, so not removed.")));
                let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
                let _ = tx.send((result, look(&host, source, false, false)));
                outcome
            },
        );
        cx.spawn(async move |this, cx| {
            let done = rx.recv_async().await.ok();
            let _ = this.update(cx, |this, cx| {
                this.finish_release_task(source, done, false, cx)
            });
        })
        .detach();
        cx.notify();
    }

    /// `done`: the task's result (`Ok` with something to tell the person) and
    /// what is on the disk now.
    fn finish_release_task(
        &mut self,
        source: &'static ReleaseSource,
        done: Option<(Result<Option<String>, String>, Known)>,
        downloaded: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.releases.entries.get_mut(&source.name) else {
            return;
        };
        entry.downloading = None;
        let succeeded = match done {
            Some((result, known)) => {
                let succeeded = result.is_ok();
                let offered = entry.known.offer.take();
                entry.known = known;
                if !succeeded && entry.known.offer.is_none() {
                    entry.known.offer = offered;
                }
                entry.failure = result.unwrap_or_else(Some);
                succeeded
            }
            None => {
                entry.failure = Some("It ended without a result.".to_string());
                false
            }
        };
        // Look again at the next tick, knowing whether a server is missing.
        entry.next = None;
        if downloaded && succeeded {
            let missing: Vec<_> = self
                .servers
                .iter()
                .filter(|server| {
                    let server = server.read(cx);
                    server.settings().enabled
                        && matches!(server.status(), ServerStatus::Missing(_))
                        && server
                            .spec()
                            .releases
                            .is_some_and(|releases| releases().name == source.name)
                })
                .cloned()
                .collect();
            for server in missing {
                server.update(cx, |server, cx| server.start(cx));
            }
        }
        cx.notify();
    }

    /// What is known of `server`'s releases. Reads only memory: the footer
    /// calls it while drawing.
    pub fn release_view(&self, server: &LanguageServer) -> Option<ReleaseView> {
        let source = (server.spec().releases?)();
        if server.settings().path.is_some() {
            return None;
        }
        let entry = self.releases.entries.get(&source.name)?;
        let installed = entry.known.installed.as_deref();
        let offer = entry
            .known
            .offer
            .clone()
            .filter(|offer| installed.is_none_or(|current| is_newer(&offer.version, current)));
        Some(ReleaseView {
            name: source.name.clone(),
            repository: source.download.github.clone(),
            pinned: source.download.pin.is_some(),
            folder: self.releases.host.store.folder(source),
            checking: entry.checking,
            downloading: entry.downloading.clone(),
            update: installed.is_some() || entry.known.old_copy,
            reason: (installed.is_none() && offer.is_none())
                .then(|| entry.known.reason.clone())
                .flatten(),
            offer,
            failure: entry.failure.clone(),
            removable: entry.known.has_versions,
        })
    }
}
