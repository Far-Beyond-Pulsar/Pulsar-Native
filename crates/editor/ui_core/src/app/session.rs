//! The editor shell's part of the project session. Joining is all a person
//! does; from there this keeps the rest of the editor in the session: the
//! shared fields ([`ui::collab::Shared`]), who has which file open (tabs and
//! File Explorer badges), tabs whose file someone else saved, and the sync
//! review when a participant's copy needs one.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use engine_fs::events::{FsEvent, FsEventSource};
use engine_fs::sync_status::{FileEditor, SessionPhase};
use engine_state::EngineContext;
use gpui::*;
use project_session::{LinkState, Session, ShareIn, Status};
use tokio::sync::broadcast::error::TryRecvError;
use ui::collab::proto::document::{CollabDocument, DocumentRegistry};
use ui::collab::proto::share::{Node, To};
use ui::collab::proto::DocumentId;
use ui::collab::{project_relative, Shared};
use ui::dock::{LazyPanel, PanelView};
use ui::ContextModal as _;

use super::PulsarApp;

/// How often the session is looked at when nothing wakes it.
const TICK: Duration = Duration::from_millis(100);

/// Panels that follow their file themselves: the level editor (the level
/// session) and the script editor (live text).
const SELF_UPDATING: [&str; 3] = ["Level Editor", "Script Editor", "Script File"];

/// The files merged character by character while they are open.
fn documents() -> Arc<DocumentRegistry> {
    let mut registry = DocumentRegistry::default();
    registry.register(CollabDocument::text(
        "text",
        &["txt", "md", "toml", "json", "wgsl", "ron", "yaml", "yml"],
    ));
    registry.register(CollabDocument::text("rust", &["rs"]));
    registry.register(CollabDocument::text(
        "script",
        &["js", "ts", "mts", "cts", "py", "lua"],
    ));
    Arc::new(registry)
}

/// One window's view of the session.
#[derive(Default)]
struct Driver {
    session: Option<Arc<Session>>,
    /// The participant the running [`Shared`] was started as.
    me: Option<u32>,
    /// Files announced as open here.
    open: BTreeSet<DocumentId>,
    /// Files shown with someone else in them.
    badged: BTreeSet<String>,
    review_opened: bool,
    /// The status bar shows a session written here.
    in_status_bar: bool,
    /// The colour the settings last asked for.
    wanted_color: Option<u32>,
    /// The colour the running [`Shared`] shows us in.
    color: u32,
    changes: Option<tokio::sync::broadcast::Receiver<FsEvent>>,
}

/// Sessions are one per process, and so is driving one.
struct Driving(WeakEntity<PulsarApp>);
impl Global for Driving {}

/// Whether this window drives the session: it did already, or the one that did
/// is gone.
fn claim(cx: &mut Context<PulsarApp>) -> bool {
    let me = cx.entity().downgrade();
    match cx.try_global::<Driving>() {
        Some(driving) if driving.0.upgrade().is_some() => driving.0 == me,
        _ => {
            cx.set_global(Driving(me));
            true
        }
    }
}

/// Run the session for `window` until it closes.
pub(super) fn spawn(window: &mut Window, cx: &mut Context<PulsarApp>) {
    cx.spawn_in(window, async move |this, cx| {
        let mut driver = Driver::default();
        // Every project window waits its turn; the one that claims it works.
        loop {
            let wake = driver.session.as_ref().map(|s| s.wake());
            let timer = cx.background_executor().timer(TICK);
            smol::future::or(
                async {
                    timer.await;
                },
                async move {
                    match wake {
                        Some(wake) => {
                            let _ = wake.recv().await;
                        }
                        None => std::future::pending().await,
                    }
                },
            )
            .await;
            let alive = this.update_in(cx, |app, window, cx| {
                if claim(cx) {
                    driver.tick(app, window, cx);
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}

impl Driver {
    fn tick(&mut self, app: &mut PulsarApp, window: &mut Window, cx: &mut Context<PulsarApp>) {
        let current = project_session::current();
        let same = match (&self.session, &current) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.end(cx);
            self.session = current;
            self.review_opened = false;
            self.wanted_color = None;
            self.changes = self
                .session
                .as_ref()
                .map(|_| engine_fs::events::subscribe());
        }
        let status = self.session.as_ref().map(|session| session.status());
        self.status_bar(status.as_ref());
        let (Some(session), Some(status)) = (self.session.clone(), status) else {
            return;
        };
        profiling::profile_scope!("session::tick");
        let joined = match status.link {
            LinkState::Connected => true,
            LinkState::Listening => session.is_host(),
            _ => false,
        };
        if joined && self.me != Some(status.me) {
            self.start(&session, cx);
        }
        let tabs = tabs(app, cx);
        if let Some(shared) = self.me.and_then(|_| Shared::get(cx)) {
            for event in session.take_share() {
                match event {
                    ShareIn::Joined(peer) => shared.peer_joined(peer, cx),
                    ShareIn::Left(peer) => shared.peer_left(peer, cx),
                    ShareIn::Data { from, bytes } => shared.receive(from, &bytes, cx),
                }
            }
            // A colour chosen in the settings goes to the host, which may
            // answer with another: the others have that one.
            let wanted = project_session::prefs::color(&project_session::prefs::display_name());
            if self
                .wanted_color
                .replace(wanted)
                .is_some_and(|before| before != wanted)
            {
                session.set_color(wanted);
            }
            if let Some(me) = status.people.iter().find(|p| p.id == status.me) {
                if me.color != self.color {
                    self.color = me.color;
                    shared.set_color(me.color, cx);
                }
            }
            let display = project_session::prefs::display();
            shared.set_display(display.cursors, display.names, cx);
            self.presence(&session, &shared, &tabs, cx);
            self.badges(&session, &shared);
        }
        self.reload_changed(&session, &tabs, window, cx);
        if !session.is_host()
            && !self.review_opened
            && session.store().progress().phase == SessionPhase::AwaitingAccept
        {
            self.review_opened = true;
            ui_multiplayer::open_sync_review(&session, cx);
        }
    }

    /// Show a direct session in the status bar. A relay session shows itself.
    fn status_bar(&mut self, status: Option<&Status>) {
        let Some(engine) = EngineContext::global() else {
            return;
        };
        match status.filter(|status| !status.relay) {
            Some(status) => {
                let account = engine.auth_profile();
                let shown = ui_multiplayer::status_bar_context(
                    status,
                    account.as_ref().map(|a| a.login.as_str()),
                    account.as_ref().and_then(|a| a.avatar_url.as_deref()),
                );
                if engine.multiuser().as_ref() != Some(&shown) {
                    engine.set_multiuser(shown);
                }
                self.in_status_bar = true;
            }
            None if std::mem::take(&mut self.in_status_bar) => engine.clear_multiuser(),
            None => {}
        }
    }

    fn start(&mut self, session: &Arc<Session>, cx: &mut App) {
        Shared::stop(cx);
        self.open.clear();
        let status = session.status();
        let Some(me) = status.people.iter().find(|p| p.id == status.me) else {
            return;
        };
        let node = Node::new(
            me.id,
            me.name.clone(),
            me.color,
            session.is_host(),
            documents(),
        );
        let wire = session.clone();
        let shared = Shared::start(
            node,
            move |outgoing| {
                for out in outgoing {
                    let to = match out.to {
                        To::All => None,
                        To::Peer(peer) => Some(peer),
                    };
                    wire.send_share(to, out.lane, out.bytes);
                }
            },
            cx,
        );
        shared.set_project_root(session.root().to_string_lossy());
        self.me = Some(status.me);
        self.color = me.color;
    }

    fn end(&mut self, cx: &mut App) {
        if self.me.take().is_some() {
            Shared::stop(cx);
        }
        self.open.clear();
        // Nobody is in any file once the session is left.
        if let Some(session) = &self.session {
            for path in &self.badged {
                session.store().set_editors(Path::new(path), Vec::new());
            }
        }
        self.badged.clear();
    }

    /// Announce the files of this window's tabs.
    fn presence(&mut self, session: &Arc<Session>, shared: &Shared, tabs: &[Tab], cx: &mut App) {
        let registry = documents();
        let root = session.root().to_string_lossy().into_owned();
        let open: BTreeSet<DocumentId> = tabs
            .iter()
            .filter_map(|tab| {
                let path = tab.file.as_ref()?.to_string_lossy();
                registry.document_id(&project_relative(&root, &path)?)
            })
            .collect();
        for gone in self.open.difference(&open) {
            shared.close_document(gone, cx);
        }
        for new in open.difference(&self.open) {
            shared.open_document(new.clone(), cx);
        }
        self.open = open;
    }

    /// Who is in which file, for the File Explorer.
    fn badges(&mut self, session: &Arc<Session>, shared: &Shared) {
        let mut files: BTreeMap<String, Vec<FileEditor>> = BTreeMap::new();
        for (document, peers) in shared.open_files() {
            let Some((_, path)) = document.as_str().split_once(':') else {
                continue;
            };
            files
                .entry(path.to_string())
                .or_default()
                .extend(peers.iter().map(|p| FileEditor {
                    participant: p.id,
                    name: p.name.to_string(),
                    color: p.color,
                }));
        }
        let store = session.store();
        for gone in self.badged.iter().filter(|path| !files.contains_key(*path)) {
            store.set_editors(Path::new(gone), Vec::new());
        }
        self.badged = files.keys().cloned().collect();
        for (path, editors) in files {
            store.set_editors(Path::new(&path), editors);
        }
    }

    /// Build again the tabs whose file someone else saved.
    fn reload_changed(
        &mut self,
        session: &Arc<Session>,
        tabs: &[Tab],
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(changes) = self.changes.as_mut() else {
            return;
        };
        let mut changed: BTreeSet<PathBuf> = BTreeSet::new();
        loop {
            match changes.try_recv() {
                Ok(event) if event.source == FsEventSource::Remote => {
                    changed.insert(event.path);
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        // An editor that shares its document field by field has the change
        // already, and keeps what is not saved yet.
        if let Some(shared) = Shared::get(cx) {
            changed.retain(|path| {
                !shared
                    .document_for(path)
                    .is_some_and(|d| shared.is_live_model(&d))
            });
        }
        if changed.is_empty() {
            return;
        }
        let root = session.root().to_string_lossy().into_owned();
        let relative = |path: &Path| project_relative(&root, &path.to_string_lossy());
        let changed: Vec<String> = changed.iter().filter_map(|p| relative(p)).collect();
        // A folder asset whose editor shares it field by field saves several
        // files; none of them is a reason to build that editor again.
        let live: Vec<String> = Shared::get(cx)
            .map(|shared| {
                shared
                    .live_models()
                    .iter()
                    .filter_map(|d| d.as_str().split_once(':').map(|(_, path)| path.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        // A tab whose inner panels were moved out cannot be built again
        // without orphaning them.
        let owners: BTreeSet<String> = tabs
            .iter()
            .filter_map(|tab| tab.panel.dump(cx).owner().map(|(file, _)| file.to_owned()))
            .collect();
        for tab in tabs {
            let Some(file) = tab.file.as_deref().and_then(relative) else {
                continue;
            };
            // A folder asset (a Blueprint class) changes with any file in it.
            let hit = changed.iter().any(|c| {
                c == &file
                    || c.strip_prefix(&file)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
            let follows = live.iter().any(|l| {
                l == &file
                    || l.strip_prefix(&file)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
            if !hit || follows || SELF_UPDATING.contains(&tab.panel.panel_name(cx)) {
                continue;
            }
            let Ok(lazy) = tab.panel.view().downcast::<LazyPanel>() else {
                continue;
            };
            let owns = tab
                .file
                .as_ref()
                .is_some_and(|f| owners.contains(f.to_string_lossy().as_ref()));
            if owns || !lazy.update(cx, |panel, cx| panel.reload(cx)) {
                window.push_notification(
                    format!("Someone else saved {file}. This tab still shows the old version; saving replaces theirs."),
                    cx,
                );
            }
        }
    }
}

struct Tab {
    panel: Arc<dyn PanelView>,
    file: Option<PathBuf>,
}

/// Every editor tab of the window.
fn tabs(app: &PulsarApp, cx: &App) -> Vec<Tab> {
    super::open_editors::center_tabs(&app.state.dock_area, cx)
        .into_iter()
        .map(|open| Tab {
            file: open.panel.panel_file_path(cx),
            panel: open.panel,
        })
        .collect()
}
