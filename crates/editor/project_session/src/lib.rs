//! The project-wide editing session (`.agents/PROJECT_SESSION_PLAN.md`).
//!
//! One [`Session`] per process carries everything over one encrypted transport
//! (direct over `pulsar_net`, or through a relay session): the project's files
//! (`engine_fs::sync`), live text fields and presence (`collab::share`), and
//! the shared editing of each open level. Two threads, both registered editor
//! services: the net loop and the file sync. Nothing here touches the UI; the
//! editor drains [`Session::take_share`] and reads [`Session::status`].
//!
//! Joining is enough to be in the session: opening a level, a script or any
//! other file needs no further step.

mod level;
mod link;
mod net;
pub mod prefs;
mod protocol;
mod publish;
mod sync;
mod tools;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use engine_fs::sync_status::SyncStatusStore;
use parking_lot::Mutex;

pub use collab::Lane;
pub use engine_fs::sync::SyncMode;
pub use level::{LevelPort, LevelRole};
pub use link::{RelayPort, RelaySend};
pub use protocol::{Identity, Person};
pub use publish::{RelayInfo, SessionResource};

use level::Held;
use net::{Cmd, Net, NetArgs};
use publish::Publisher;

/// Most live-field messages waiting for the UI; past it the oldest go (the
/// protocol repairs what was missed).
const MAX_SHARE_QUEUE: usize = 20_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkState {
    /// The host, waiting for and serving participants.
    #[default]
    Listening,
    Connecting,
    Connected,
    /// The connection dropped; it is being made again.
    Reconnecting,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub host: bool,
    pub relay: bool,
    pub link: LinkState,
    /// `address:port` joined, or `port N` hosted.
    pub endpoint: String,
    /// The join token (the host's; empty for a participant).
    pub token: String,
    /// Our participant number (the host is 0).
    pub me: u32,
    pub people: Vec<Person>,
    pub root: PathBuf,
    /// The project was read for sync.
    pub sync_open: bool,
    pub error: Option<String>,
}

/// A change to the live-field channel.
#[derive(Debug)]
pub enum ShareIn {
    Joined(u32),
    Left(u32),
    Data { from: u32, bytes: Vec<u8> },
}

pub(crate) struct Shared {
    pub status: Mutex<Status>,
    publisher: Publisher,
    share: Mutex<VecDeque<ShareIn>>,
    pub levels: Mutex<HashMap<String, Held>>,
    generation: AtomicU64,
    wake_tx: smol::channel::Sender<()>,
    wake_rx: smol::channel::Receiver<()>,
}

impl Shared {
    fn new(status: Status) -> Arc<Self> {
        let (wake_tx, wake_rx) = smol::channel::bounded(1);
        Arc::new(Self {
            status: Mutex::new(status),
            publisher: Publisher::default(),
            share: Mutex::default(),
            levels: Mutex::default(),
            generation: AtomicU64::new(1),
            wake_tx,
            wake_rx,
        })
    }

    pub fn changed(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        self.publisher.publish(&self.status);
        let _ = self.wake_tx.try_send(());
    }

    pub fn update(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.status.lock());
        self.changed();
    }

    pub fn share_in(&self, event: ShareIn) {
        {
            let mut share = self.share.lock();
            if share.len() >= MAX_SHARE_QUEUE {
                share.pop_front();
            }
            share.push_back(event);
        }
        let _ = self.wake_tx.try_send(());
    }
}

/// How the participants reach each other.
pub enum Via {
    /// Listen on a port (the host), or connect to `address` (a participant).
    Direct { port: u16, address: String },
    /// Through a relay session the Multiplayer window holds.
    Relay(RelayPort),
}

pub struct Config {
    /// This machine's copy of the project.
    pub root: PathBuf,
    pub via: Via,
    /// The join token. Empty on a host: one is made.
    pub token: String,
    pub name: String,
    /// `0x00RRGGBB`.
    pub color: u32,
    /// The account the others see this person as, if it is shared.
    pub identity: Identity,
    /// For a participant: the sync mode to use, stored before connecting.
    pub mode: Option<SyncMode>,
    /// The status store (the engine's, except in tests).
    pub store: Arc<SyncStatusStore>,
}

pub struct Session {
    shared: Arc<Shared>,
    commands: Sender<Cmd>,
    net: Mutex<Option<editor_task_queue::ServiceHandle<()>>>,
    sync: Mutex<Option<editor_task_queue::ServiceHandle<()>>>,
    store: Arc<SyncStatusStore>,
    host: bool,
    root: PathBuf,
}

fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u8(0);
    hasher.finish()
}

/// An unguessable join token.
pub fn new_token() -> String {
    format!("{:016x}{:016x}", random(), random())
}

impl Session {
    pub fn host(config: Config) -> Result<Arc<Self>, String> {
        Self::start(config, true)
    }

    pub fn join(config: Config) -> Result<Arc<Self>, String> {
        Self::start(config, false)
    }

    fn start(config: Config, host: bool) -> Result<Arc<Self>, String> {
        let Config {
            root,
            via,
            token,
            name,
            color,
            identity,
            mode,
            store,
        } = config;
        if !engine_fs::virtual_fs::is_dir(&root) {
            return Err(format!("'{}' is not a project folder", root.display()));
        }
        let name = protocol::clean_name(&name);
        let token = match token.trim() {
            "" if host => new_token(),
            "" => return Err("Enter the session's join token or password".to_string()),
            token => token.to_string(),
        };
        let relay = matches!(via, Via::Relay(_));
        let (transport, endpoint): (Box<dyn link::Transport>, String) = match via {
            Via::Direct { port, address } => {
                if host {
                    let (wire, bound) = link::DirectHost::listen(port, &token)?;
                    (Box::new(wire), format!("port {bound}"))
                } else {
                    let address = address.trim().to_string();
                    if address.is_empty() {
                        return Err("Enter the host's address (address:port)".to_string());
                    }
                    (Box::new(link::DirectGuest::new(&address, &token)), address)
                }
            }
            Via::Relay(port) => {
                let wire: Box<dyn link::Transport> = if host {
                    Box::new(link::RelayHost::new(port, &token))
                } else {
                    Box::new(link::RelayGuest::new(port, &token))
                };
                (wire, "relay".to_string())
            }
        };
        if let Some(mode) = mode.filter(|_| !host) {
            engine_fs::sync::set_mode(&root, mode)
                .map_err(|e| format!("could not store the sync mode: {e}"))?;
        }
        let shared = Shared::new(Status {
            host,
            relay,
            link: if host {
                LinkState::Listening
            } else {
                LinkState::Connecting
            },
            endpoint,
            token: if host { token.clone() } else { String::new() },
            root: root.clone(),
            ..Status::default()
        });
        let (commands, command_rx) = channel();
        let (sync_tx, sync_rx) = channel();
        let args = NetArgs {
            shared: shared.clone(),
            transport,
            host,
            name,
            color,
            identity: identity.cleaned(),
            key: random(),
            commands: commands.clone(),
            sync: sync_tx.clone(),
        };
        let sync = sync::spawn(sync::SyncArgs {
            root: root.clone(),
            authority: host,
            store: store.clone(),
            commands: sync_rx,
            wake: sync_tx,
            net: commands.clone(),
        })
        .map_err(|e| format!("could not start the session's sync thread: {e}"))?;
        let description = editor_task_queue::ServiceDescription::new(
            "Project session network",
            "collab",
            "Session net",
            editor_task_queue::ThreadRole::Service,
        )
        .owner("project session")
        .heartbeat(std::time::Duration::from_secs(10));
        let net = editor_task_queue::spawn_service(description, move |ctx| {
            Net::new(args).run(command_rx, ctx)
        })
        .map_err(|e| format!("could not start the session's network thread: {e}"))?;
        Ok(Arc::new(Self {
            shared,
            commands,
            net: Mutex::new(Some(net)),
            sync: Mutex::new(Some(sync)),
            store,
            host,
            root,
        }))
    }

    pub fn is_host(&self) -> bool {
        self.host
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub fn store(&self) -> &Arc<SyncStatusStore> {
        &self.store
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().clone()
    }

    /// Keep `target` showing this session, from now until
    /// [`Self::unpublish`]. It is written when the status changes, on the
    /// thread that changed it.
    pub fn publish_to(&self, target: SessionResource) {
        self.shared.publisher.attach(target, &self.shared.status);
    }

    /// Stop publishing and clear the target.
    pub fn unpublish(&self) {
        self.shared.publisher.detach();
    }

    /// The relay server this session goes through, for those who show it.
    pub fn set_relay_info(&self, relay: RelayInfo) {
        self.shared.publisher.set_relay(relay, &self.shared.status);
    }

    /// The measured latency to the relay server.
    pub fn set_latency_ms(&self, latency_ms: Option<u32>) {
        self.shared
            .publisher
            .set_latency(latency_ms, &self.shared.status);
    }

    /// Moves with the status, the people and the level table.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Fires (coalesced) when something is waiting for the editor.
    pub fn wake(&self) -> smol::channel::Receiver<()> {
        self.shared.wake_rx.clone()
    }

    pub fn take_share(&self) -> Vec<ShareIn> {
        self.shared.share.lock().drain(..).collect()
    }

    /// Send live-field bytes: to `to`, or to everyone this end talks to.
    pub fn send_share(&self, to: Option<u32>, lane: Lane, bytes: Vec<u8>) {
        let _ = self.commands.send(Cmd::Share { to, lane, bytes });
    }

    /// Show us in `color` (`0x00RRGGBB`) from now on; the host picks another
    /// free one if somebody has it.
    pub fn set_color(&self, color: u32) {
        let _ = self.commands.send(Cmd::Color(color));
    }

    /// Whether this copy may be edited now.
    pub fn may_edit(&self) -> bool {
        self.store.may_edit()
    }

    /// Who is here, us included.
    pub fn people(&self) -> Vec<Person> {
        self.shared.status.lock().people.clone()
    }

    /// Hold `path` (project relative, forward slashes) open. Drop the lease to
    /// let it go.
    pub fn level_open(self: &Arc<Self>, path: &str) -> Option<LevelLease> {
        if !protocol::valid_level_path(path) {
            return None;
        }
        let first = {
            let mut levels = self.shared.levels.lock();
            let held = levels.entry(path.to_string()).or_default();
            held.refs += 1;
            held.refs == 1
        };
        if first {
            let _ = self.commands.send(Cmd::LevelOpen(path.to_string()));
        }
        Some(LevelLease {
            session: self.clone(),
            path: path.to_string(),
        })
    }

    /// Who holds each level this process has open.
    pub fn open_levels(&self) -> BTreeMap<String, (u32, Vec<u32>)> {
        self.shared
            .levels
            .lock()
            .iter()
            .map(|(p, h)| (p.clone(), (h.authority, h.members.clone())))
            .collect()
    }

    fn level_release(&self, path: &str) {
        let last = {
            let mut levels = self.shared.levels.lock();
            let Some(held) = levels.get_mut(path) else {
                return;
            };
            held.refs = held.refs.saturating_sub(1);
            let last = held.refs == 0;
            if last {
                held.close();
                levels.remove(path);
            }
            last
        };
        if last {
            let _ = self.commands.send(Cmd::LevelClose(path.to_string()));
        }
    }

    fn level_role(&self, path: &str) -> Option<LevelRole> {
        let status = self.shared.status.lock();
        let me = status.me;
        let person = status.people.iter().find(|p| p.id == me)?;
        let (name, color) = (person.name.clone(), person.color);
        drop(status);
        let levels = self.shared.levels.lock();
        let held = levels.get(path)?;
        let port = held.port.clone().filter(|p| !p.is_closed())?;
        Some(LevelRole {
            generation: held.generation,
            me,
            authority: held.authority,
            name,
            color,
            port,
        })
    }

    /// Stop the threads. Does not wait; a session started right after waits for
    /// this one's file state to be saved.
    pub fn stop(&self) {
        let _ = self.commands.send(Cmd::Stop);
        let net = self.net.lock().take();
        if let Some(sync) = self.sync.lock().take() {
            sync::retire(sync);
        }
        drop(net);
        self.shared.changed();
    }

    /// [`Self::stop`], waiting until both threads ended.
    pub fn stop_and_wait(&self) {
        let _ = self.commands.send(Cmd::Stop);
        if let Some(net) = self.net.lock().take() {
            let _ = net.join();
        }
        if let Some(sync) = self.sync.lock().take() {
            let _ = sync.join();
        }
        sync::wait_for_previous();
    }

    pub fn is_stopped(&self) -> bool {
        self.net.lock().is_none()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.is_stopped() {
            self.stop();
        }
    }
}

/// A level held open in the session.
pub struct LevelLease {
    session: Arc<Session>,
    path: String,
}

impl LevelLease {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    /// Our role in the level now; `None` until the host said, and while the
    /// connection is down.
    pub fn role(&self) -> Option<LevelRole> {
        self.session.level_role(&self.path)
    }
}

impl Drop for LevelLease {
    fn drop(&mut self) {
        self.session.level_release(&self.path);
    }
}

// ── The process's session ───────────────────────────────────────────────────

static CURRENT: Mutex<Option<Arc<Session>>> = Mutex::new(None);
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// The running session, if any.
pub fn current() -> Option<Arc<Session>> {
    CURRENT.lock().clone()
}

/// Moves when a session starts or ends.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

fn install(start: impl FnOnce() -> Result<Arc<Session>, String>) -> Result<Arc<Session>, String> {
    let mut current = CURRENT.lock();
    // A session that failed for good is replaced.
    if current
        .as_ref()
        .is_some_and(|s| s.status().link != LinkState::Failed)
    {
        return Err("A session is already running; leave it first".to_string());
    }
    if let Some(failed) = current.take() {
        failed.unpublish();
        failed.stop();
    }
    let session = start()?;
    *current = Some(session.clone());
    if let Some(engine) = engine_state::EngineContext::global() {
        session.publish_to(engine.multiuser.clone());
    }
    CHANGES.fetch_add(1, Ordering::Release);
    Ok(session)
}

/// Host a session and make it this process's.
pub fn host(config: Config) -> Result<Arc<Session>, String> {
    install(|| Session::host(config))
}

/// Join a session and make it this process's.
pub fn join(config: Config) -> Result<Arc<Session>, String> {
    install(|| Session::join(config))
}

/// Leave (or stop hosting). False when there was no session.
pub fn leave() -> bool {
    let session = CURRENT.lock().take();
    let Some(session) = session else { return false };
    session.unpublish();
    session.stop();
    CHANGES.fetch_add(1, Ordering::Release);
    true
}
