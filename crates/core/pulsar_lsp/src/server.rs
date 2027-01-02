//! One language server process: the generic client.
//!
//! A [`LanguageServer`] is an entity for one `(server, root)`. Its process
//! runs on a registered service thread (`editor_task_queue::spawn_service`,
//! shown in the Tasks window with its own log): the thread locates and
//! spawns the executable, performs the handshake, then reads the server's
//! output until it ends, answering the server's own requests as they come
//! ([`crate::protocol`]). What the UI needs is sent to the entity over a
//! channel and applied there, so the entity never blocks and nothing polls
//! per frame.
//!
//! The entity owns the state a person sees ([`ServerStatus`], through
//! [`Session`]) and the documents the server has open ([`Documents`]); it
//! emits [`ServerEvent`]s and writes the server's diagnostics into the
//! shared [`DiagnosticsStore`].

mod client;
mod config;
mod handler;
mod install;
mod messages;
mod process;
mod watched_files;

#[cfg(test)]
mod tests;

pub use handler::{default_configuration, location_target};

use handler::ServerHandler;
use process::run_server;

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{select_biased, FutureExt as _};
use gpui::{AppContext as _, Context, Entity, EventEmitter, Task};
use parking_lot::Mutex;
use serde_json::{json, Value};

use engine_fs::watchers::{watch_file_boxed, watch_folder_boxed, WatchFile, WatchFolder};

use crate::diagnostics::{DiagnosticsStore, ServerId};
use crate::documents::Documents;
use crate::protocol::Connection;
use crate::session::{ServerEvent, ServerStatus, Session, StopReason};
use pulsar_language::settings::{ServerSettings, TraceLevel};
use pulsar_language::spec::{
    LanguageServerSpec, ProgressKind, ServerCommandSpec, ServerContext, ServerSignal,
};
use pulsar_language::Language;

/// How long a server may spend locating, spawning and answering `initialize`
/// before it is reported as failed (a hard cap, not a readiness heuristic).
const START_CAP: Duration = Duration::from_secs(300);

/// A server that crashes is started again this long after, up to
/// `MAX_RESTARTS` crashes within `CRASH_WINDOW`: one that keeps crashing is
/// left stopped with its error.
const RESTART_DELAY: Duration = Duration::from_secs(2);
const MAX_RESTARTS: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(5 * 60);

/// How often the entity checks the readiness cap and the start cap.
const TICK: Duration = Duration::from_secs(1);

/// What the server's thread talks over.
enum Transport {
    /// Locate the executable, spawn it, talk over its stdio.
    Process,
    /// Talk over streams that are already connected.
    Attached(
        Box<dyn std::io::Read + Send>,
        Box<dyn std::io::Write + Send>,
    ),
}

/// What the server's thread tells the entity.
enum Msg {
    ConfigChanged,
    /// Something the footer can show while starting ("Installing ...").
    Detail(String),
    Spawned(Arc<Connection>),
    Initialized {
        capabilities: Value,
    },
    Failed(String),
    /// The server or its runtime is not installed.
    Missing(String),
    Progress {
        token: String,
        kind: ProgressKind,
        title: Option<String>,
        message: Option<String>,
        percentage: Option<u32>,
    },
    Signal(ServerSignal),
    Diagnostics {
        path: PathBuf,
        diagnostics: Vec<ui::diagnostics::Diagnostic>,
    },
    ApplyEdit {
        id: Value,
        params: Value,
    },
    Exited(String),
}

pub struct LanguageServer {
    language: &'static Language,
    spec: &'static LanguageServerSpec,
    id: ServerId,
    project_root: PathBuf,
    settings: ServerSettings,
    session: Session,
    documents: Mutex<Documents>,
    connection: Option<Arc<Connection>>,
    child: Arc<Mutex<Option<Child>>>,
    service: Option<editor_task_queue::ServiceHandle<()>>,
    /// The person-approved install in flight (see [`LanguageServer::install`]).
    installing: bool,
    /// The message of the last install that failed, until another start or
    /// install clears it.
    install_failure: Option<String>,
    _install_pump: Option<Task<()>>,
    diagnostics: Entity<DiagnosticsStore>,
    capabilities: Value,
    triggers: Vec<char>,
    /// Identifies the current process: messages of an older one are dropped.
    generation: u64,
    config_changed: bool,
    /// The configuration files of the current process.
    baseline: config::Baseline,
    /// What watches them (see [`LanguageServer::watch_with`]).
    watch: WatchFile,
    watch_folder: WatchFolder,
    started_at: Option<Instant>,
    /// What starting is doing now ("Installing the server...").
    detail: String,
    last_activity: Instant,
    /// When the process ended on its own, within `CRASH_WINDOW`.
    crashes: Vec<Instant>,
    /// Files the workspace has been prepared for since the start.
    prepared: std::collections::HashSet<PathBuf>,
    _pump: Option<Task<()>>,
}

impl EventEmitter<ServerEvent> for LanguageServer {}

impl LanguageServer {
    /// A server of `language`, which has `spec` as its server.
    pub fn new(
        language: &'static Language,
        spec: &'static LanguageServerSpec,
        root: PathBuf,
        project_root: PathBuf,
        settings: ServerSettings,
        diagnostics: Entity<DiagnosticsStore>,
    ) -> Self {
        Self {
            language,
            spec,
            id: ServerId {
                server: spec.id,
                root,
            },
            project_root,
            settings,
            session: Session::new(spec),
            documents: Mutex::new(Documents::default()),
            connection: None,
            child: Arc::new(Mutex::new(None)),
            service: None,
            installing: false,
            install_failure: None,
            _install_pump: None,
            diagnostics,
            capabilities: Value::Null,
            triggers: Vec::new(),
            generation: 0,
            config_changed: false,
            baseline: Default::default(),
            watch: watch_file_boxed,
            watch_folder: watch_folder_boxed,
            started_at: None,
            detail: String::new(),
            last_activity: Instant::now(),
            crashes: Vec::new(),
            prepared: Default::default(),
            _pump: None,
        }
    }

    pub fn id(&self) -> &ServerId {
        &self.id
    }

    /// The editor task the server runs as (its log), while it runs.
    pub fn task_id(&self) -> Option<editor_task_queue::TaskId> {
        self.service
            .as_ref()
            .map(editor_task_queue::ServiceHandle::id)
    }

    /// The language this server is of.
    pub fn language(&self) -> &'static Language {
        self.language
    }

    pub fn spec(&self) -> &'static LanguageServerSpec {
        self.spec
    }

    pub fn root(&self) -> &Path {
        &self.id.root
    }

    pub fn settings(&self) -> &ServerSettings {
        &self.settings
    }

    pub(super) fn config_changed(&self) -> bool {
        self.config_changed
    }

    pub fn status(&self) -> &ServerStatus {
        self.session.status()
    }

    pub fn is_running(&self) -> bool {
        self.session.status().is_running()
    }

    /// Whether the server has answered `initialize`: it can take documents
    /// and requests.
    pub fn is_initialized(&self) -> bool {
        self.session.status().is_initialized()
    }

    /// What starting is doing now (locating, installing); empty otherwise.
    pub fn detail(&self) -> &str {
        match self.session.status() {
            ServerStatus::Starting => &self.detail,
            _ => "",
        }
    }

    pub fn diagnostics(&self) -> &Entity<DiagnosticsStore> {
        &self.diagnostics
    }

    pub fn commands(&self) -> &'static [ServerCommandSpec] {
        self.spec.commands
    }

    /// The characters the server asked completion on (empty until it has
    /// answered `initialize`).
    pub fn completion_trigger_characters(&self) -> Vec<char> {
        self.triggers.clone()
    }

    /// Whether the server takes incremental changes (otherwise full text).
    pub fn supports_incremental_sync(&self) -> bool {
        let sync = self.capabilities.get("textDocumentSync");
        let kind = sync.and_then(|sync| {
            sync.as_u64()
                .or_else(|| sync.get("change").and_then(Value::as_u64))
        });
        kind == Some(2)
    }

    pub fn open_document_count(&self) -> usize {
        self.documents.lock().len()
    }

    pub fn last_activity(&self) -> Instant {
        self.last_activity
    }

    fn context(&self) -> ServerContext {
        ServerContext {
            root: self.id.root.clone(),
            project_root: self.project_root.clone(),
            settings: self.settings.clone(),
        }
    }

    fn emit_all(&mut self, events: Vec<ServerEvent>, cx: &mut Context<Self>) {
        let stopped = events
            .iter()
            .any(|event| matches!(event, ServerEvent::Error(_) | ServerEvent::Stopped(_)));
        for event in events {
            cx.emit(event);
        }
        if stopped {
            // The process is gone or going: it knows no documents and its
            // diagnostics are no longer true.
            self.on_process_gone(cx);
        }
        cx.notify();
    }

    fn on_process_gone(&mut self, cx: &mut Context<Self>) {
        self.documents.lock().forget_all();
        self.triggers.clear();
        self.capabilities = Value::Null;
        let id = self.id.clone();
        self.diagnostics
            .update(cx, |store, cx| store.clear_server(&id, cx));
    }

    // ---- lifecycle --------------------------------------------------------

    /// A discovery probe can report a missing executable before the first
    /// open. That first file still gets a real launch attempt, including the
    /// plugin's full diagnostics. A stopped or failed process is not retried.
    pub(crate) fn awaiting_first_start(&self) -> bool {
        self.generation == 0
    }

    /// Drop a pending offer when its probe no longer applies. The next scan
    /// will check the new path if the server is still enabled.
    pub(crate) fn stale_discovery(&self, settings: &ServerSettings) -> bool {
        self.awaiting_first_start() && (!settings.enabled || settings.path != self.settings.path)
    }

    /// Set the initial status for the footer's Added event. A probe is not
    /// a failed start, so it should not emit an error toast.
    pub(crate) fn mark_unavailable(&mut self) {
        self.install_failure = None;
        self.session.missing(format!(
            "{} or its runtime was not found.",
            self.spec.display_name
        ));
    }

    /// Watch configuration files and registered folders through the host's
    /// watcher. A server started by a plugin's code would otherwise subscribe
    /// to a table nothing serves.
    pub(crate) fn watch_with(&mut self, watch: WatchFile, watch_folder: WatchFolder) {
        self.watch = watch;
        self.watch_folder = watch_folder;
    }

    /// Start the process (a no-op while one is running).
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.start_with(Transport::Process, cx);
    }

    /// Run the server over an existing pair of streams instead of spawning a
    /// process: the spec's workspace preparation and the handshake still run,
    /// but nothing is located or launched. For servers that are already
    /// connected, and for tests that script a server on a pipe.
    pub fn attach(
        &mut self,
        reader: impl std::io::Read + Send + 'static,
        writer: impl std::io::Write + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.start_with(Transport::Attached(Box::new(reader), Box::new(writer)), cx);
    }

    fn start_with(&mut self, transport: Transport, cx: &mut Context<Self>) {
        if self.is_running() || self.installing {
            return;
        }
        self.kill_process();
        // An old reader can still be handling EOF after a restart. Its
        // cleanup must never take the replacement process from this slot.
        self.child = Arc::new(Mutex::new(None));
        self.generation += 1;
        self.config_changed = false;
        let watches = self.watch_folder;
        self.baseline = config::Baseline::new(self.watch);
        let baseline = self.baseline.clone();
        let files = self.language.config_files;
        let generation = self.generation;
        self.started_at = Some(Instant::now());
        self.prepared.clear();
        self.detail.clear();
        self.install_failure = None;
        let events = self.session.starting();
        for event in events {
            cx.emit(event);
        }

        let (tx, rx) = flume::unbounded::<Msg>();
        let context = Arc::new(self.context());
        let spec = self.spec;
        let child_slot = self.child.clone();
        let title = format!("{} ({})", spec.display_name, self.id.root.display());
        let description = editor_task_queue::ServiceDescription::new(
            format!("Language server: {title}"),
            "language-server",
            format!("lsp: {}", spec.id),
            editor_task_queue::ThreadRole::Io,
        )
        .owner("pulsar_lsp")
        .heartbeat(Duration::from_secs(30));
        let thread_tx = tx.clone();
        let spawned = editor_task_queue::spawn_service(description, move |task| {
            run_server(
                spec, files, baseline, context, child_slot, thread_tx, task, transport, watches,
            );
        });
        match spawned {
            Ok(handle) => self.service = Some(handle),
            Err(error) => {
                let events = self
                    .session
                    .failed(format!("could not start a thread: {error}"));
                self.emit_all(events, cx);
                return;
            }
        }
        drop(tx);

        // The pump: apply what the thread sends, and tick the caps.
        self._pump = Some(cx.spawn(async move |this, cx| loop {
            let next = select_biased! {
                message = rx.recv_async().fuse() => Some(message),
                _ = cx.background_executor().timer(TICK).fuse() => None,
            };
            let alive = match next {
                Some(Ok(message)) => this
                    .update(cx, |this, cx| this.on_message(generation, message, cx))
                    .is_ok(),
                Some(Err(_)) => break,
                None => this
                    .update(cx, |this, cx| this.on_tick(generation, cx))
                    .is_ok(),
            };
            if !alive {
                break;
            }
        }));
        cx.notify();
    }

    /// Prepares the workspace again for a file the running server has not
    /// seen: one added since it started may need the workspace to say so.
    pub fn prepare_for(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(prepare) = self.spec.prepare_workspace else {
            return;
        };
        if !self.is_initialized() || !self.prepared.insert(path.to_path_buf()) {
            return;
        }
        let context = self.context();
        let baseline = self.baseline.clone();
        cx.background_spawn(async move {
            baseline.absorb(|| {
                if let Err(error) = prepare(&context) {
                    tracing::warn!("could not prepare the workspace: {error}");
                }
            });
        })
        .detach();
    }

    fn kill_process(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.close();
        }
        if let Some(service) = self.service.take() {
            service.request_stop();
        }
        if let Some(mut child) = self.child.lock().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Stop the process. Its documents and diagnostics go with it.
    pub fn stop(&mut self, reason: StopReason, cx: &mut Context<Self>) {
        self.generation += 1;
        self.config_changed = false;
        self.kill_process();
        self._pump = None;
        // The installer can still finish on its worker. Its result must not
        // relaunch a server that has been stopped or disabled.
        self._install_pump = None;
        self.installing = false;
        self.install_failure = None;
        let events = self.session.stopped(reason);
        self.emit_all(events, cx);
    }

    /// Stop and start again. The pause is not a sleep: the old process is
    /// gone before this returns, and the new one starts on its own thread.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.stop(StopReason::Requested, cx);
        self.start(cx);
    }

    /// Adopt new settings. Returns whether the process needs a restart for
    /// them to take effect (the caller decides when).
    pub fn apply_settings(&mut self, settings: ServerSettings) -> bool {
        let restart =
            std::mem::take(&mut self.config_changed) || self.settings.needs_restart(&settings);
        if let Some(connection) = &self.connection {
            connection.set_trace(settings.trace);
            if settings.trace != self.settings.trace {
                let _ =
                    connection.notify("$/setTrace", json!({ "value": settings.trace.as_str() }));
            }
        }
        self.settings = settings;
        restart
    }
}

impl Drop for LanguageServer {
    fn drop(&mut self) {
        self.kill_process();
    }
}
