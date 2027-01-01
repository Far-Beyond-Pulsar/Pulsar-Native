//! Shared editing of the level: one session over the live scene.
//!
//! The scene is one replicated document (`engine_collaboration`); this module
//! is the editor's side of it. The session runs on its own **net thread**
//! ([`core::NetCore`], registered with the editor's thread registry): it owns
//! the connection, the authority or replica, the lossy pose stream, and it
//! reads and writes the one scene world through short locks and the scene's
//! change journals. The frame loop never waits for it.
//!
//! [`LevelCollab`] is what the editor holds: a handle. Its methods queue a
//! command (bounded), write a latest-value cell, or read an immutable
//! snapshot the net thread published. None of them does I/O or takes the
//! scene lock for more than a read.
//!
//! * **Local edits** already happened: `execute_command` or a plugin edit
//!   changed the world. [`LevelCollab::capture`] reads the objects that may
//!   change before, again after, and [`LevelCollab::record`] queues the pair;
//!   the net thread turns the difference into one op. Edits nobody recorded
//!   (a property field, a gizmo drag) are found by the net thread from the
//!   scene's change journals: a moving object streams as lossy pose samples
//!   and is committed as an exact op once it rests.
//! * **Remote edits** are applied by the net thread straight into the world;
//!   [`Pump::remote_changed`] tells the editor to bump its revision.
//! * **Undo** while a session is open is the participant's own.
//! * **Ids** minted while a session is open carry the participant's namespace.
//!
//! Tests (and any caller that wants determinism) use the manual mode: a
//! session that is not [`LevelCollab::spawn`]ed is stepped by
//! [`LevelCollab::pump`] on a clock set with [`LevelCollab::set_clock`].

pub mod carets;
mod control;
pub mod core;
pub mod session;
pub mod shared;
mod tcp;
pub mod watch;

pub use control::{status, Status};
pub use shared::NetStats;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use collab::host::ConnId;
use collab::{DocumentId, Lane, LocalError, ObjectId, Presence, Reject, Role};
use engine_collaboration::Tags;
use pulsar_scenedb::World;
use serde_json::Value;

use self::core::NetCore;
use self::shared::{Cmd, Shared, Snapshot, CMD_BOUND, OVERFLOW_BOUND};
use crate::scene_edit::collab::LiveScene;
use crate::scene_edit::objects;

pub use self::core::SceneDoc;
pub use tcp::{
    connect as connect_tcp, connect_secure, listen as listen_tcp, listen_secure, ClientOpts,
    Roster, TcpClientWire, TcpHostWire,
};

/// The document kind of a level.
pub const KIND: &str = "level";

/// A client's connection, as the editor provides it.
pub trait ClientWire: Send {
    fn send(&mut self, lane: Lane, bytes: &[u8]);
    /// Append every message that arrived.
    fn recv(&mut self, out: &mut Vec<Vec<u8>>);
    fn is_open(&self) -> bool;
}

/// The host's connections.
pub trait HostWire: Send {
    /// Connections accepted since the last call.
    fn accept(&mut self) -> Vec<ConnId>;
    fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>);
    fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]);
    /// Connections that closed since the last call.
    fn closed(&mut self) -> Vec<ConnId>;
    fn kick(&mut self, conn: ConnId);
}

/// The nodes of some objects at one moment: what [`LevelCollab::record`]
/// compares.
#[derive(Default, Clone)]
pub struct Capture(BTreeMap<String, Value>);

impl Capture {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What a pump learned.
#[derive(Default, Debug)]
pub struct Pump {
    /// The scene changed from the network: bump the revision and redraw.
    pub remote_changed: bool,
    /// Someone else's selection or caret changed.
    pub presence_changed: bool,
    pub selections_changed: bool,
    pub carets_changed: bool,
    pub views_changed: bool,
    /// Edits of ours the authority refused (already rolled back).
    pub rejected: Vec<Reject>,
    /// The state drifted from the authority and was repaired.
    pub resynced: bool,
    /// Connection came up or went down.
    pub connected: Option<bool>,
    /// Why the session could not be joined or broke (refused, protocol error).
    pub error: Option<String>,
    /// `remote_changed` is only because other people moved objects (the world
    /// already shows it): bump the revision, but selection sync and rescans
    /// are not needed.
    pub moves_only: bool,
    /// Other people's moves landed or are being eased in.
    pub remote_moves: bool,
}

/// What the editor redraws after a pump.
#[derive(Debug, Default, PartialEq)]
pub struct Redraw {
    /// The level editor itself. Its panels follow the level on their own.
    pub editor: bool,
    /// The text fields, which show the others' carets.
    pub text_fields: bool,
    /// Every window.
    pub everything: bool,
}

impl Pump {
    /// Another person's selection or caret redraws the level editor and the
    /// text fields only. Their edits, other than moves, still redraw
    /// everything.
    pub fn redraw(&self) -> Redraw {
        Redraw {
            editor: self.remote_changed || self.presence_changed || self.views_changed,
            text_fields: self.presence_changed,
            everything: self.remote_changed && !self.moves_only,
        }
    }
}

/// Shortest gap between two "the scene changed" notices while objects move.
const NOTICE_GAP: Duration = Duration::from_millis(100);

/// The level's tags: the defaults, except that a transform is sent at once.
/// The pose stream paces a drag itself; a merge window would only add latency.
pub(crate) fn tags() -> Tags {
    Tags::default().rule(
        "transform",
        collab::Policy::SHARED.rate(collab::Rate::Coalesce(0)),
    )
}

fn doc_id(level: &str) -> DocumentId {
    DocumentId::new(KIND, level)
        .unwrap_or_else(|_| DocumentId::new(KIND, "level").expect("a valid id"))
}

/// Admits a participant that presents the session token.
struct TokenAuth {
    token: Vec<u8>,
    role: Role,
}

impl collab::host::Authenticator for TokenAuth {
    fn authenticate(&mut self, _name: &str, auth: &[u8]) -> Result<Role, ()> {
        // Compare every byte regardless of where they differ.
        let same = auth.len() == self.token.len()
            && auth
                .iter()
                .zip(&self.token)
                .fold(0u8, |a, (x, y)| a | (x ^ y))
                == 0;
        if same {
            Ok(self.role)
        } else {
            Err(())
        }
    }
}

/// Wakes one editor's drain loop: the net thread and whoever opens or closes
/// a session send into it (never blocking: one slot, a full slot already means
/// "wake up").
#[derive(Clone)]
pub struct CollabWake {
    send: smol::channel::Sender<()>,
    receive: smol::channel::Receiver<()>,
}

impl Default for CollabWake {
    fn default() -> Self {
        let (send, receive) = smol::channel::bounded(1);
        Self { send, receive }
    }
}

impl CollabWake {
    pub fn wake(&self) {
        let _ = self.send.try_send(());
    }

    /// Waits for the next [`Self::wake`], or takes one that waited.
    pub async fn woken(&self) {
        let _ = self.receive.recv().await;
    }
}

/// A shared editing session over the level in `scene`.
pub struct LevelCollab {
    shared: Arc<Shared>,
    cmd_tx: SyncSender<Cmd>,
    /// Commands the channel could not take yet (bounded by [`OVERFLOW_BOUND`]).
    overflow: VecDeque<Cmd>,
    /// The session itself while it is stepped by hand (tests); `None` once
    /// [`Self::spawn`]ed.
    core: Option<Box<NetCore>>,
    thread: Option<editor_task_queue::ServiceHandle<()>>,
    scene: LiveScene,
    host: bool,
    last_selection: Vec<String>,
    clock: Option<u64>,
    moves_owed: bool,
    notice_sent: Option<Instant>,
    closed: bool,
    /// Our recent edits, newest last: what each changed, to see before an undo
    /// whether someone else has changed it since.
    mine: VecDeque<(Capture, Capture)>,
    /// The ones taken back, for redo.
    taken_back: Vec<(Capture, Capture)>,
    /// An undo was held back once to say what it would take with it.
    undo_asked: bool,
}

/// How many of our edits are remembered for the warning before an undo.
const REMEMBERED_EDITS: usize = 128;

/// Whether a value our edit (`before` to `after`) changed is something else in
/// `now`.
fn changed_since(before: &Capture, after: &Capture, now: &Capture) -> bool {
    after.0.iter().any(|(id, after)| {
        let (Some(before), Some(now)) = (before.0.get(id), now.0.get(id)) else {
            return false;
        };
        after.as_object().is_some_and(|fields| {
            fields
                .iter()
                .any(|(k, v)| before.get(k) != Some(v) && now.get(k) != Some(v))
        })
    })
}

impl LevelCollab {
    fn assemble(
        shared: Arc<Shared>,
        cmd_tx: SyncSender<Cmd>,
        core: NetCore,
        scene: LiveScene,
        host: bool,
    ) -> Self {
        LevelCollab {
            shared,
            cmd_tx,
            overflow: VecDeque::new(),
            core: Some(Box::new(core)),
            thread: None,
            scene,
            host,
            last_selection: Vec::new(),
            clock: None,
            moves_owed: false,
            notice_sent: None,
            closed: false,
            mine: VecDeque::new(),
            taken_back: Vec::new(),
            undo_asked: false,
        }
    }

    /// Host a session over `scene`: this editor is the authority, and
    /// whoever presents `token` joins as an editor.
    pub fn host(scene: LiveScene, level: &str, token: &str, wire: Box<dyn HostWire>) -> Self {
        let shared = Shared::new();
        let (tx, rx) = sync_channel(CMD_BOUND);
        let core = NetCore::host(Arc::clone(&shared), rx, scene.clone(), level, token, wire);
        Self::assemble(shared, tx, core, scene, true)
    }

    /// Join a session; `scene` is replaced by the authority's scene once
    /// joined, so open an empty level first.
    pub fn join(
        scene: LiveScene,
        level: &str,
        name: &str,
        token: &str,
        wire: Box<dyn ClientWire>,
    ) -> Self {
        let shared = Shared::new();
        let (tx, rx) = sync_channel(CMD_BOUND);
        let core = NetCore::guest(
            Arc::clone(&shared),
            rx,
            scene.clone(),
            level,
            name,
            token,
            wire,
        );
        Self::assemble(shared, tx, core, scene, false)
    }

    /// Send none of this editor's own changes while `store` refuses edits. What
    /// the others do still arrives. Before [`Self::spawn`].
    pub fn set_edit_gate(&mut self, store: &'static engine_fs::sync_status::SyncStatusStore) {
        if let Some(core) = &mut self.core {
            core.gate = Some(store);
        }
    }

    /// Run the session on its own thread from now on. The thread is a
    /// registered service (`collab` category) with a heartbeat.
    pub fn spawn(&mut self) -> std::io::Result<()> {
        let Some(mut core) = self.core.take() else {
            return Ok(());
        };
        core.set_clock(None);
        let handle = editor_task_queue::spawn_service(
            editor_task_queue::ServiceDescription::new(
                "Shared editing net loop",
                "collab",
                "Collab net",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("level editor")
            .heartbeat(Duration::from_secs(3)),
            move |ctx| run(*core, ctx),
        )?;
        self.thread = Some(handle);
        Ok(())
    }

    /// Wake `f` (from the net thread) when something is waiting for [`Self::pump`].
    pub fn set_wake(&self, f: Arc<dyn Fn() + Send + Sync>) {
        self.shared.set_wake(Some(f));
    }

    /// Run on a clock the caller sets (milliseconds), not the real one: a test
    /// that steps time itself (manual mode only). `None` goes back to the real clock.
    pub fn set_clock(&mut self, ms: Option<u64>) {
        self.clock = ms;
        if let Some(core) = &mut self.core {
            core.set_clock(ms);
        }
    }

    /// Counters of the net loop.
    pub fn net_stats(&self) -> NetStats {
        self.shared.counters.read()
    }

    /// Have the host broadcast its digest at the next step (tests).
    #[cfg(test)]
    pub fn force_digest(&mut self) {
        if let Some(c) = &mut self.core {
            c.force_digest();
        }
    }

    /// Objects being streamed out or eased in now (manual mode).
    pub fn moving(&self) -> usize {
        self.core.as_ref().map_or(0, |c| c.moving())
    }

    fn snap(&self) -> Arc<Snapshot> {
        Arc::clone(&self.shared.snap.lock())
    }

    fn send(&mut self, cmd: Cmd) {
        // In manual mode the command runs now, on the caller's clock.
        self.shared.counters.queue_depth.fetch_add(1, Relaxed);
        while let Some(c) = self.overflow.pop_front() {
            match self.cmd_tx.try_send(c) {
                Ok(()) => {}
                Err(TrySendError::Full(c)) => {
                    self.overflow.push_front(c);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
        if !self.overflow.is_empty() {
            self.shared.counters.cmd_overflow.fetch_add(1, Relaxed);
            if self.overflow.len() >= OVERFLOW_BOUND {
                self.overflow.pop_front();
            }
            self.overflow.push_back(cmd);
        } else if let Err(e) = self.cmd_tx.try_send(cmd) {
            match e {
                TrySendError::Full(c) => {
                    self.shared.counters.cmd_overflow.fetch_add(1, Relaxed);
                    self.overflow.push_back(c);
                }
                TrySendError::Disconnected(_) => {}
            }
        }
        self.shared.poke();
    }

    pub fn is_host(&self) -> bool {
        self.host
    }

    /// Our participant id once known (the host is 0).
    pub fn participant(&self) -> Option<u32> {
        self.snap().participant
    }

    /// Joined and caught up, or hosting.
    pub fn is_live(&self) -> bool {
        self.snap().live
    }

    // ---- local edits ------------------------------------------------------

    /// The nodes of `ids` and everything under them, now.
    pub fn capture(&self, world: &World, ids: &[String]) -> Capture {
        profiling::profile_scope!("collab::ui::capture");
        capture_ids(world, ids)
    }

    /// Tell the session what a command did: the difference between `before`
    /// and `after` (see [`Self::capture`]). Queued for the net thread; a
    /// refused edit comes back as [`Pump::rejected`] and is rolled back there.
    /// (In manual mode the edit is taken at once and its refusal returned.)
    pub fn record(&mut self, before: &Capture, after: &Capture) -> Result<(), LocalError> {
        let done = self.record_as(before, after, true);
        if done.is_ok() && before.0 != after.0 {
            if self.mine.len() == REMEMBERED_EDITS {
                self.mine.pop_front();
            }
            self.mine.push_back((before.clone(), after.clone()));
            self.taken_back.clear();
            self.undo_asked = false;
        }
        done
    }

    /// Tell the session what plugins changed that no node says
    /// (`crate::extend::SharedEdits`), already in the world. Changes too big
    /// for one op are sent as several, each an undo step.
    pub fn record_plugin(&mut self, changes: Vec<engine_collaboration::PluginChange>) {
        let mut op: Vec<engine_collaboration::PluginChange> = Vec::new();
        let mut size = 0;
        for change in changes {
            let bytes = change.data.len().max(change.inverse.len());
            if !op.is_empty()
                && (size + bytes > engine_collaboration::ops::MAX_PLUGIN_DATA
                    || op.len() == engine_collaboration::ops::MAX_EDITS)
            {
                self.record_plugin_op(std::mem::take(&mut op));
                size = 0;
            }
            size += bytes;
            op.push(change);
        }
        if !op.is_empty() {
            self.record_plugin_op(op);
        }
    }

    fn record_plugin_op(&mut self, changes: Vec<engine_collaboration::PluginChange>) {
        // Nothing of a node changes, so there is nothing to warn about on undo;
        // the entry keeps the warnings in step with the history.
        if self.mine.len() == REMEMBERED_EDITS {
            self.mine.pop_front();
        }
        self.mine.push_back(Default::default());
        self.taken_back.clear();
        self.undo_asked = false;
        match &mut self.core {
            Some(core) => core.record_plugin_now(changes),
            None => self.send(Cmd::Plugin(changes)),
        }
    }

    /// Whether to hold an undo back and ask: it would also undo a change
    /// someone else made to the same object since our edit. Says so once, so
    /// that asking again goes ahead.
    pub fn hold_undo(&mut self, world: &World) -> bool {
        let Some((before, after)) = self.mine.back() else {
            return false;
        };
        let ids: Vec<String> = after.0.keys().cloned().collect();
        let overtaken = changed_since(before, after, &capture_ids(world, &ids));
        let hold = overtaken && !self.undo_asked;
        self.undo_asked = hold;
        hold
    }

    /// The names and colours of the other people who have `id` selected.
    pub fn others_on(&self, id: &str) -> Vec<(String, u32)> {
        let people = &self.snap().people;
        self.selected_by(id)
            .into_iter()
            .filter(|(who, _)| Some(*who) != self.participant())
            .map(|(who, color)| {
                let name = people
                    .iter()
                    .find(|(p, ..)| *p == who)
                    .map_or_else(String::new, |(_, name, ..)| name.clone());
                (name, color)
            })
            .collect()
    }

    fn record_as(
        &mut self,
        before: &Capture,
        after: &Capture,
        undoable: bool,
    ) -> Result<(), LocalError> {
        if let Some(core) = &mut self.core {
            return core.record_now(before, after, undoable);
        }
        self.send(Cmd::Record {
            before: before.clone(),
            after: after.clone(),
            undoable,
        });
        Ok(())
    }

    /// Take back this participant's last edit. `Ok(true)` when something can be
    /// (threaded: when there was something to take back at the time of the call).
    pub fn undo(&mut self) -> Result<bool, LocalError> {
        let done = self.step_history(true);
        if let Ok(true) = done {
            self.taken_back.extend(self.mine.pop_back());
        }
        done
    }

    pub fn redo(&mut self) -> Result<bool, LocalError> {
        let done = self.step_history(false);
        if let Ok(true) = done {
            self.mine.extend(self.taken_back.pop());
        }
        done
    }

    fn step_history(&mut self, undo: bool) -> Result<bool, LocalError> {
        if let Some(core) = &mut self.core {
            return core.undo_now(undo);
        }
        let can = if undo {
            self.can_undo()
        } else {
            self.can_redo()
        };
        if can {
            self.send(if undo { Cmd::Undo } else { Cmd::Redo });
        }
        Ok(can)
    }

    pub fn can_undo(&self) -> bool {
        self.snap().can_undo
    }

    pub fn can_redo(&self) -> bool {
        self.snap().can_redo
    }

    // ---- presence ---------------------------------------------------------

    fn local_change(&self, f: impl FnOnce(&mut shared::LocalPresence) -> bool) {
        {
            let mut l = self.shared.local.lock();
            if !f(&mut l) {
                return;
            }
            l.generation += 1;
        }
        self.shared.poke();
    }

    /// [`Self::set_selection`] when `ids` differs from what was last shared.
    pub fn sync_selection(&mut self, ids: &[String]) {
        if self.last_selection != ids {
            self.set_selection(ids);
        }
    }

    /// Share which objects this participant has selected.
    pub fn set_selection(&mut self, ids: &[String]) {
        self.last_selection = ids.to_vec();
        self.local_change(|l| {
            l.selection = ids.to_vec();
            true
        });
    }

    /// Share where this participant's editor camera is (world position, yaw
    /// and pitch). Cheap: a cell write; the net thread paces what is sent.
    pub fn set_view(&mut self, position: [f64; 3], yaw: f32, pitch: f32) {
        let view = (
            [position[0] as f32, position[1] as f32, position[2] as f32],
            [yaw, pitch],
        );
        self.local_change(|l| {
            if l.view == Some(view) {
                return false;
            }
            l.view = Some(view);
            true
        });
    }

    /// Share the caret in a text field (`None` when no text field of this
    /// participant has focus): the object, the field's name and the byte offset.
    pub fn set_caret(&mut self, caret: Option<(&str, &str, usize)>) {
        let caret = caret.map(|(o, f, at)| (o.to_string(), f.to_string(), at));
        self.local_change(|l| {
            if l.caret == caret {
                return false;
            }
            l.caret = caret;
            true
        });
    }

    /// The others' carets in `field` of `object`: `(color, byte offset)`.
    pub fn carets_in(&self, object: &str, field: &str) -> Vec<(u32, usize)> {
        let (obj, field) = (engine_collaboration::selection_key(object), field_id(field));
        self.snap()
            .presences
            .iter()
            .filter_map(|(_, pr)| match (pr.focus, pr.caret) {
                (Some(f), Some((_, at))) if f.obj == obj && f.field == field => {
                    Some((pr.color, at as usize))
                }
                _ => None,
            })
            .collect()
    }

    /// Everyone else's selection: `(participant, color, selected objects)`, the
    /// objects as [`engine_collaboration::selection_key`] of their id.
    pub fn selections(&self) -> Vec<(u32, u32, Vec<ObjectId>)> {
        self.snap()
            .presences
            .iter()
            .map(|(p, pr)| (*p, pr.color, pr.selection.clone()))
            .collect()
    }

    /// Where the others' editor cameras are: `(participant, color, position, [yaw, pitch])`.
    pub fn views(&self) -> Vec<(u32, u32, [f32; 3], [f32; 2])> {
        self.snap()
            .presences
            .iter()
            .filter_map(|(p, pr): &(u32, Presence)| Some((*p, pr.color, pr.pointer?, pr.look?)))
            .collect()
    }

    /// Who else has `id` selected: `(participant, color)`.
    pub fn selected_by(&self, id: &str) -> Vec<(u32, u32)> {
        let key = engine_collaboration::selection_key(id);
        self.selections()
            .into_iter()
            .filter(|(_, _, sel)| sel.contains(&key))
            .map(|(p, c, _)| (p, c))
            .collect()
    }

    /// `(participant, name, connected)` for everyone the host knows.
    pub fn participants(&self) -> Vec<(u32, String, bool)> {
        let s = self.snap();
        if !s.host {
            return Vec::new();
        }
        s.people
            .iter()
            .filter(|(p, ..)| *p != 0)
            .map(|(p, n, up, _)| (*p, n.clone(), *up))
            .collect()
    }

    /// Everyone in the session, us included: `(participant, name, connected, color)`.
    pub fn people(&self) -> Vec<(u32, String, bool, u32)> {
        self.snap().people.clone()
    }

    pub fn is_connected(&self) -> bool {
        self.snap().connected
    }

    /// The last refusal or protocol error, if the session is stuck on one.
    pub fn last_error(&self) -> Option<String> {
        self.snap().error.clone()
    }

    // ---- the network ------------------------------------------------------

    /// What the net thread has for the editor, without waiting. In manual mode
    /// this also steps the session once.
    pub fn pump(&mut self) -> Pump {
        profiling::profile_scope!("collab::ui::drain");
        let manual = self.core.is_some();
        if let Some(core) = &mut self.core {
            core.step();
        }
        self.shared.rearm();
        let o = std::mem::take(&mut *self.shared.out.lock());
        let mut out = Pump::default();
        let structural = o.structural || !o.rejected.is_empty() || o.resynced;
        let mut moves = o.moves;
        // The editor is told of moves at a gentler pace than the world moves.
        if !manual && moves && !structural {
            let due = self.notice_sent.is_none_or(|t| t.elapsed() >= NOTICE_GAP);
            if !due {
                self.moves_owed = true;
                moves = false;
            }
        }
        if !manual
            && !moves
            && !structural
            && self.moves_owed
            && self.notice_sent.is_none_or(|t| t.elapsed() >= NOTICE_GAP)
        {
            moves = true;
        }
        if moves || structural {
            self.moves_owed = false;
            self.notice_sent = Some(Instant::now());
        }
        out.remote_changed = moves || structural;
        out.moves_only = moves && !structural;
        out.remote_moves = o.moves;
        out.selections_changed = o.selections;
        out.carets_changed = o.carets;
        out.views_changed = o.views;
        out.presence_changed = o.selections || o.carets;
        out.rejected = o.rejected;
        out.resynced = o.resynced;
        out.connected = o.connected;
        out.error = o.error;
        out
    }

    /// Whether the editor should drain again soon (moves were held back).
    pub fn drain_owed(&self) -> bool {
        self.moves_owed
    }

    /// Leave: later ids are minted as before. The net thread ends.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(core) = &mut self.core {
            core.close();
        }
        self.shared.stop.store(true, Relaxed);
        self.shared.poke();
        if let Some(t) = self.thread.take() {
            t.request_stop();
        }
    }

    /// The scene this session edits.
    pub fn scene(&self) -> &LiveScene {
        &self.scene
    }

    /// Show this participant to the others as `name` (before [`Self::spawn`]).
    pub fn set_name(&mut self, name: &str) {
        match &mut self.core {
            Some(core) => core.set_name(name.to_string()),
            None => self.send(Cmd::Name(name.to_string())),
        }
    }

    /// Show this participant to the others in `color` (before [`Self::spawn`]).
    pub fn set_color(&mut self, color: u32) {
        match &mut self.core {
            Some(core) => core.set_color(color),
            None => self.send(Cmd::Color(color)),
        }
    }

    /// One line on where the session stands, for logs and tests.
    pub fn debug_state(&self) -> String {
        self.snap().debug.clone()
    }
}

impl Drop for LevelCollab {
    fn drop(&mut self) {
        self.close();
    }
}

/// The net thread: step, and wait when there is nothing to do. After any
/// activity it waits only [`BUSY`] between steps for [`HOT`], so a burst is
/// answered quickly; otherwise [`IDLE`]. Both waits end early when unparked
/// (the UI queued a command). It never spins: a yield loop took a core and ran
/// about 180,000 steps a second, which alone filled a profiler recording.
fn run(mut core: NetCore, ctx: &editor_task_queue::TaskContext) {
    const HOT: Duration = Duration::from_millis(40);
    const BUSY: Duration = Duration::from_micros(250);
    const IDLE: Duration = Duration::from_micros(500);
    let shared = Arc::clone(&core.shared);
    shared.set_thread(std::thread::current());
    let mut hot_until = Instant::now();
    let mut n: u32 = 0;
    loop {
        if shared.stop.load(Relaxed) || ctx.is_cancelled() {
            break;
        }
        n = n.wrapping_add(1);
        if n.is_multiple_of(256) {
            ctx.heartbeat();
        }
        let busy = core.step();
        let now = Instant::now();
        if busy || core.wants_fast() {
            hot_until = now + HOT;
        }
        if now < hot_until {
            std::thread::park_timeout(BUSY);
        } else {
            ctx.set_idle(true);
            std::thread::park_timeout(IDLE);
            ctx.set_idle(false);
        }
    }
    core.close();
}

fn color_of(pid: u32) -> u32 {
    const PALETTE: [u32; 8] = [
        0xE5484D, 0x3E63DD, 0x30A46C, 0xF76B15, 0x8E4EC6, 0x12A594, 0xD6409F, 0xAB6400,
    ];
    PALETTE[(pid as usize) % PALETTE.len()]
}

/// Captures up to this many objects carry their place among their siblings.
const ORDERED_CAPTURE_MAX: usize = 64;

/// The nodes of `ids` and everything under them in `world`.
pub fn capture_ids(world: &World, ids: &[String]) -> Capture {
    let mut out = BTreeMap::new();
    let mut cache = std::collections::HashMap::new();
    let mut stack: Vec<String> = ids.to_vec();
    while let Some(id) = stack.pop() {
        if out.contains_key(&id) {
            continue;
        }
        // A small capture also records each object's place among its siblings (one
        // scan per parent); a big one (a subtree delete) does not: its undo appends.
        let node = if out.len() < ORDERED_CAPTURE_MAX {
            crate::scene_edit::collab::capture_node(world, &id, &mut cache)
        } else {
            crate::scene_edit::collab::node_of(world, &id)
        };
        let Some(node) = node else { continue };
        out.insert(id.clone(), node);
        stack.extend(objects::get_children(world, &id));
    }
    Capture(out)
}

/// A short stable number for a field's name.
fn field_id(name: &str) -> u16 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ u32::from(b)).wrapping_mul(16777619);
    }
    (h ^ (h >> 16)) as u16
}
