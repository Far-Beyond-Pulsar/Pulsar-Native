//! Shared editing of the level: one session over the live scene.
//!
//! The scene is one replicated document (`engine_collaboration`); this module
//! is the editor's side of it, sans-IO like the protocol: the editor
//! hands it the clock and the connection, and it says what changed.
//!
//! * **Local edits** already happened: `execute_command`, a gizmo drag or a
//!   plugin edit changed the world. [`LevelCollab::capture`] reads the
//!   objects that may change before, again after, and [`LevelCollab::record`]
//!   turns the difference into one op for the authority. Nothing is wrapped
//!   per command or per component kind: whatever the command did to those
//!   objects is what replicates.
//! * **Remote edits** are applied by the session straight into the world
//!   (through [`LiveScene`]); [`Pump::remote_changed`] tells the editor to
//!   bump its revision so the panels follow.
//! * **Undo** while a session is open is the participant's own: it takes
//!   back that participant's last edit and leaves other people's edits to the
//!   same object alone.
//! * **Ids** minted while a session is open carry the participant's
//!   namespace, so two editors never create the same id.

pub mod carets;
mod control;
mod glide;
pub mod relay;
mod tcp;

pub use control::{host, host_over_relay, join, join_over_relay, leave, status, Status};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use collab::host::{ConnId, Out};
use collab::{
    DocumentAdapter, ObjectId, Client, ClientEvent, DocEvent, DocumentId, Host, HostConfig, Lane, Limits, LocalError, Presence, Reject, Role,
};
use engine_collaboration::{SceneAdapter, SceneOp, Tags};
use engine_backend::scene::{SceneWorldExt as _, Transform};
use parking_lot::Mutex;
use pulsar_scenedb::World;
use serde_json::Value;

use crate::scene_edit::collab::LiveScene;
use crate::scene_edit::objects;

pub use tcp::{connect as connect_tcp, listen as listen_tcp, TcpClientWire, TcpHostWire};

/// The adapter the session replicates.
pub type SceneDoc = SceneAdapter<glide::GlideScene>;

/// The document kind of a level.
pub const KIND: &str = "level";

/// The class schema fingerprints both ends must agree on: none, the scene
/// document is JSON nodes and carries no typed classes of its own.
fn schemas() -> Vec<(String, u64)> {
    Vec::new()
}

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
    /// Someone else's selection changed: redraw the marks (hierarchy dots,
    /// viewport tags), nothing in the scene moved.
    pub presence_changed: bool,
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
    /// Other people's moves landed or are being eased in this tick: the world
    /// changed and the session explains it.
    pub remote_moves: bool,
}

enum Side {
    Host {
        host: Box<Host>,
        wire: Box<dyn HostWire>,
        conns: Vec<ConnId>,
        undo: Vec<SceneOp>,
        redo: Vec<SceneOp>,
    },
    Guest {
        client: Box<Client>,
        wire: Box<dyn ClientWire>,
        hello_sent: bool,
        was_connected: bool,
    },
}

/// A shared editing session over the level in `scene`.
pub struct LevelCollab {
    side: Side,
    id: DocumentId,
    scene: LiveScene,
    started: Instant,
    participant: Option<u32>,
    namespace_set: bool,
    last_selection: Vec<String>,
    host_presence: Presence,
    /// The world revision last seen, and whether an op or a remote change
    /// explains it (anything else is an edit nobody recorded).
    seen_revision: u64,
    seen_world: u64,
    seen_presence: u64,
    /// Where this participant's editor camera is and where it looks, as last shared.
    my_view: Option<([f32; 3], [f32; 2])>,
    view_sent: u64,
    /// The text field this participant is typing in and the caret in it, as last shared.
    my_caret: Option<(ObjectId, u16, u32)>,
    /// Every object's node as the session last knew it, to find what an edit
    /// nobody recorded changed (a property editor that writes the world
    /// directly): see [`Self::settle`].
    shadow: Option<Capture>,
    shadow_stale: bool,
    scan_due: Option<u64>,
    scan_gap: u64,
    explained: bool,
    digest_due: Option<u64>,
    error: Option<String>,
    token: String,
    endpoint: String,
    /// Other people's moves, eased into the world (see [`glide`]).
    glide: Arc<Mutex<glide::GlideState>>,
    /// A clock set by hand (tests); the real one otherwise.
    clock: Option<u64>,
    /// What a streamed drag last sent for each selected object: its transform
    /// and its whole node, so the next sample is a diff of two known nodes
    /// and nothing is read whole per tick.
    sent: HashMap<String, (Transform, Value)>,
    stream_next: u64,
    notice_owed: bool,
    notice_sent: u64,
    was_gliding: bool,
    stats: StreamStats,
}

/// What the move stream did, for tests and the status line.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamStats {
    /// Streamed ops sent.
    pub ops: u64,
    /// Object poses those ops carried.
    pub poses: u64,
    /// Samples skipped because the link was behind.
    pub held_back: u64,
    /// Whole-scene scans for unrecorded edits that ran (a drag needs none).
    pub scans: u64,
}

/// The level's tags: the defaults, except that a transform is sent at once.
/// The default merges a transform edit for 40 ms before sending it, which suits
/// a caller that writes every frame; the move stream paces itself (one pose
/// per 16 ms), so the merge would only add that much latency.
fn tags() -> Tags {
    Tags::default().rule("transform", collab::Policy::SHARED.rate(collab::Rate::Coalesce(0)))
}

fn doc_id(level: &str) -> DocumentId {
    DocumentId::new(KIND, level).unwrap_or_else(|_| DocumentId::new(KIND, "level").expect("a valid id"))
}

/// Admits a participant that presents the session token.
struct TokenAuth {
    token: Vec<u8>,
    role: Role,
}

impl collab::host::Authenticator for TokenAuth {
    fn authenticate(&mut self, _name: &str, auth: &[u8]) -> Result<Role, ()> {
        // Compare every byte regardless of where they differ.
        let same = auth.len() == self.token.len() && auth.iter().zip(&self.token).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
        if same {
            Ok(self.role)
        } else {
            Err(())
        }
    }
}

impl LevelCollab {
    /// Host a session over `scene`: this editor is the authority, and
    /// whoever presents `token` joins as an editor.
    pub fn host(scene: LiveScene, level: &str, token: &str, wire: Box<dyn HostWire>) -> Self {
        let id = doc_id(level);
        let mut cfg = HostConfig::new(schemas());
        // A digest hashes the whole scene: one per few seconds of a 60 Hz drag, not one a second.
        cfg.digest_every = 256;
        let mut host = Host::new(cfg, Box::new(TokenAuth { token: token.as_bytes().to_vec(), role: Role::Editor }));
        let glide = Arc::new(Mutex::new(glide::GlideState::default()));
        let doc = SceneAdapter::new(glide::GlideScene::new(scene.clone(), Arc::clone(&glide)), tags());
        host.add_doc(id.clone(), doc).expect("a fresh host takes its document");
        Self::with_side(Side::Host { host: Box::new(host), wire, conns: Vec::new(), undo: Vec::new(), redo: Vec::new() }, id, scene, Some(0), glide)
    }

    fn with_side(side: Side, id: DocumentId, scene: LiveScene, participant: Option<u32>, glide: Arc<Mutex<glide::GlideState>>) -> Self {
        LevelCollab {
            side,
            id,
            scene,
            started: Instant::now(),
            participant,
            namespace_set: false,
            last_selection: Vec::new(),
            host_presence: Presence::default(),
            seen_revision: 0,
            seen_world: 0,
            seen_presence: 0,
            my_view: None,
            view_sent: 0,
            my_caret: None,
            shadow: None,
            shadow_stale: false,
            scan_due: None,
            scan_gap: 0,
            explained: false,
            digest_due: None,
            error: None,
            token: String::new(),
            endpoint: String::new(),
            glide,
            clock: None,
            sent: HashMap::new(),
            stream_next: 0,
            notice_owed: false,
            notice_sent: 0,
            was_gliding: false,
            stats: StreamStats::default(),
        }
    }

    /// Join a session; `scene` is replaced by the authority's scene once
    /// joined, so open an empty level first.
    pub fn join(scene: LiveScene, level: &str, name: &str, token: &str, wire: Box<dyn ClientWire>) -> Self {
        let id = doc_id(level);
        let mut client = Client::new(name, schemas(), Limits::default()).with_auth(token.as_bytes().to_vec());
        let glide = Arc::new(Mutex::new(glide::GlideState::default()));
        client.add_doc(id.clone(), SceneAdapter::new(glide::GlideScene::new(scene.clone(), Arc::clone(&glide)), tags()));
        Self::with_side(Side::Guest { client: Box::new(client), wire, hello_sent: false, was_connected: false }, id, scene, None, glide)
    }

    fn now(&self) -> u64 {
        self.clock.unwrap_or_else(|| self.started.elapsed().as_millis() as u64)
    }

    /// Run on a clock the caller sets (milliseconds), not the real one: a test
    /// that steps time itself. `None` goes back to the real clock.
    pub fn set_clock(&mut self, ms: Option<u64>) {
        self.clock = ms;
    }

    /// Show other people's moves eased in instead of as they land (see
    /// [`glide`]). Off by default so a bare session writes the world exactly.
    pub fn smooth_remote_moves(&mut self, on: bool) {
        let mut g = self.glide.lock();
        g.enabled = on;
        if !on {
            g.take_remote();
        }
    }

    /// Objects being eased in right now.
    pub fn gliding(&self) -> usize {
        self.glide.lock().active()
    }

    /// What the move stream has sent so far.
    pub fn stream_stats(&self) -> StreamStats {
        self.stats
    }

    pub fn is_host(&self) -> bool {
        matches!(self.side, Side::Host { .. })
    }

    /// Our participant id once known (the host is 0).
    pub fn participant(&self) -> Option<u32> {
        self.participant
    }

    /// Joined and caught up, or hosting.
    pub fn is_live(&self) -> bool {
        match &self.side {
            Side::Host { .. } => true,
            Side::Guest { client, .. } => client.doc::<SceneDoc>(&self.id).is_some_and(|r| r.is_live()),
        }
    }

    // ---- local edits ------------------------------------------------------

    /// The nodes of `ids` and everything under them, now.
    pub fn capture(&self, world: &World, ids: &[String]) -> Capture {
        capture_ids(world, ids)
    }

    /// Tell the session what a command did: the difference between `before`
    /// and `after` (see [`Self::capture`]). A refused edit is rolled back
    /// here, in the world, and returned.
    pub fn record(&mut self, before: &Capture, after: &Capture) -> Result<(), LocalError> {
        for id in before.0.keys().chain(after.0.keys()) {
            self.sent.remove(id);
        }
        let result = self.record_inner(before, after);
        if result.is_ok() {
            if let Some(shadow) = &mut self.shadow {
                for id in before.0.keys() {
                    if !after.0.contains_key(id) {
                        shadow.0.remove(id);
                    }
                }
                for (id, node) in &after.0 {
                    shadow.0.insert(id.clone(), node.clone());
                }
            }
        }
        result
    }

    fn record_inner(&mut self, before: &Capture, after: &Capture) -> Result<(), LocalError> {
        self.record_with(before, after, true)
    }

    /// [`Self::record`] for a change that is shared but not a step of its own
    /// (see [`Self::settle`]): it adds nothing to this participant's undo.
    fn record_streaming(&mut self, before: &Capture, after: &Capture) -> Result<(), LocalError> {
        let result = self.record_with(before, after, false);
        if result.is_ok() {
            if let Some(shadow) = &mut self.shadow {
                for id in before.0.keys() {
                    if !after.0.contains_key(id) {
                        shadow.0.remove(id);
                    }
                }
                for (id, node) in &after.0 {
                    shadow.0.insert(id.clone(), node.clone());
                }
            }
        }
        result
    }

    fn record_with(&mut self, before: &Capture, after: &Capture, undoable: bool) -> Result<(), LocalError> {
        self.explained = true;
        let now = self.now();
        let id = self.id.clone();
        match &mut self.side {
            Side::Host { host, wire, conns, undo, redo } => {
                let Some(doc) = host.doc::<SceneDoc>(&id) else { return Ok(()) };
                let Some((op, u)) = doc.local_change(&before.0, &after.0) else { return Ok(()) };
                let inverse = doc.inverse(&op, &u);
                match host.submit_local_applied::<SceneDoc>(&id, op, now) {
                    Ok((outs, _)) => {
                        send_all(wire.as_mut(), conns, outs);
                        if undoable {
                            redo.clear();
                            if let Some(i) = inverse {
                                undo.push(i);
                                if undo.len() > 256 {
                                    undo.remove(0);
                                }
                            }
                        }
                        Ok(())
                    }
                    Err(r) => Err(r.into()),
                }
            }
            Side::Guest { client, .. } => {
                let Some(replica) = client.doc_mut::<SceneDoc>(&id) else { return Ok(()) };
                let Some((op, u)) = replica.doc().local_change(&before.0, &after.0) else { return Ok(()) };
                if undoable {
                    replica.local_applied(op, u, now).map(drop)
                } else {
                    replica.local_applied_streaming(op, u, now).map(drop)
                }
            }
        }
    }

    /// Take back this participant's last edit. `true` when the scene changed.
    pub fn undo(&mut self) -> Result<bool, LocalError> {
        self.step(true)
    }

    pub fn redo(&mut self) -> Result<bool, LocalError> {
        self.step(false)
    }

    fn step(&mut self, undo: bool) -> Result<bool, LocalError> {
        self.explained = true;
        self.shadow_stale = true;
        self.sent.clear();
        let now = self.now();
        let id = self.id.clone();
        match &mut self.side {
            Side::Host { host, wire, conns, undo: us, redo: rs } => {
                let (from, to) = if undo { (us, rs) } else { (rs, us) };
                let Some(op) = from.pop() else { return Ok(false) };
                let ids = op.object_ids();
                let before = self.scene.with_world(|w| capture_ids(w, &ids));
                match host.submit_local::<SceneDoc>(&id, op, now) {
                    Ok((outs, _)) => {
                        send_all(wire.as_mut(), conns, outs);
                        let after = self.scene.with_world(|w| capture_ids(w, &ids));
                        // What takes this step back: the change from after to before.
                        if let Some(back) = host.doc::<SceneDoc>(&id).and_then(|d| d.local_change(&after.0, &before.0)) {
                            to.push(back.0);
                        }
                        Ok(true)
                    }
                    Err(r) => Err(r.into()),
                }
            }
            Side::Guest { client, .. } => {
                let Some(r) = client.doc_mut::<SceneDoc>(&id) else { return Ok(false) };
                if undo {
                    r.undo(now)
                } else {
                    r.redo(now)
                }
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        match &self.side {
            Side::Host { undo, .. } => !undo.is_empty(),
            Side::Guest { client, .. } => client.doc::<SceneDoc>(&self.id).is_some_and(|r| r.can_undo()),
        }
    }

    pub fn can_redo(&self) -> bool {
        match &self.side {
            Side::Host { redo, .. } => !redo.is_empty(),
            Side::Guest { client, .. } => client.doc::<SceneDoc>(&self.id).is_some_and(|r| r.can_redo()),
        }
    }

    // ---- presence ---------------------------------------------------------

    /// [`Self::set_selection`] when `ids` differs from what was last shared.
    pub fn sync_selection(&mut self, ids: &[String]) {
        if self.last_selection != ids {
            self.last_selection = ids.to_vec();
            self.set_selection(ids);
        }
    }

    /// Share which objects this participant has selected.
    pub fn set_selection(&mut self, ids: &[String]) {
        self.last_selection = ids.to_vec();
        self.share_presence();
    }

    /// Share where this participant's editor camera is (world position, yaw
    /// and pitch). Call as often as you like: it is sent at most 10 times a
    /// second and only when it moved.
    pub fn set_view(&mut self, position: [f64; 3], yaw: f32, pitch: f32) {
        let view = ([position[0] as f32, position[1] as f32, position[2] as f32], [yaw, pitch]);
        if self.my_view == Some(view) {
            return;
        }
        let now = self.now();
        if self.view_sent > 0 && now < self.view_sent + 100 {
            return;
        }
        self.view_sent = now.max(1);
        self.my_view = Some(view);
        self.share_presence();
    }

    /// Share the caret in a text field (`None` when no text field of this
    /// participant has focus): the object, the field's name and the byte offset.
    pub fn set_caret(&mut self, caret: Option<(&str, &str, usize)>) {
        let caret = caret.map(|(object, field, at)| (engine_collaboration::selection_key(object), field_id(field), at as u32));
        if caret == self.my_caret {
            return;
        }
        self.my_caret = caret;
        self.share_presence();
    }

    /// The others' carets in `field` of `object`: `(color, byte offset)`.
    pub fn carets_in(&self, object: &str, field: &str) -> Vec<(u32, usize)> {
        let (obj, field) = (engine_collaboration::selection_key(object), field_id(field));
        let all: Vec<(u32, Presence)> = match &self.side {
            Side::Guest { client, .. } => client
                .doc::<SceneDoc>(&self.id)
                .map(|r| r.presences().map(|(p, pr)| (p, pr.clone())).collect())
                .unwrap_or_default(),
            Side::Host { host, .. } => host.presences(&self.id).into_iter().map(|(p, pr)| (p, pr.clone())).collect(),
        };
        all.into_iter()
            .filter_map(|(_, pr)| match (pr.focus, pr.caret) {
                (Some(f), Some((_, at))) if f.obj == obj && f.field == field => Some((pr.color, at as usize)),
                _ => None,
            })
            .collect()
    }

    fn share_presence(&mut self) {
        let color = color_of(self.participant.unwrap_or(0));
        let presence = Presence {
            color,
            pointer: self.my_view.map(|v| v.0),
            look: self.my_view.map(|v| v.1),
            focus: self.my_caret.map(|(obj, field, _)| collab::ids::FieldKey { obj, field }),
            caret: self.my_caret.map(|(_, _, at)| (at, at)),
            selection: self.last_selection.iter().map(|i| engine_collaboration::selection_key(i)).collect(),
            active: true,
            ..Default::default()
        };
        match &mut self.side {
            Side::Guest { client, .. } => {
                if let Some(r) = client.doc_mut::<SceneDoc>(&self.id) {
                    r.set_presence(presence);
                }
            }
            Side::Host { host, wire, conns, .. } => {
                let outs = host.set_local_presence(&self.id, &presence);
                send_all(wire.as_mut(), conns, outs);
                self.host_presence = presence;
            }
        }
    }

    /// Everyone else's selection: `(participant, color, selected objects)`, the
    /// objects as [`engine_collaboration::selection_key`] of their id.
    pub fn selections(&self) -> Vec<(u32, u32, Vec<ObjectId>)> {
        match &self.side {
            Side::Guest { client, .. } => client
                .doc::<SceneDoc>(&self.id)
                .map(|r| r.presences().map(|(p, pr)| (p, pr.color, pr.selection.clone())).collect())
                .unwrap_or_default(),
            Side::Host { host, .. } => host.presences(&self.id).into_iter().map(|(p, pr)| (p, pr.color, pr.selection.clone())).collect(),
        }
    }

    /// Where the others' editor cameras are: `(participant, color, position, [yaw, pitch])`.
    pub fn views(&self) -> Vec<(u32, u32, [f32; 3], [f32; 2])> {
        let pick = |p: u32, pr: &Presence| Some((p, pr.color, pr.pointer?, pr.look?));
        match &self.side {
            Side::Guest { client, .. } => client.doc::<SceneDoc>(&self.id).map(|r| r.presences().filter_map(|(p, pr)| pick(p, pr)).collect()).unwrap_or_default(),
            Side::Host { host, .. } => host.presences(&self.id).into_iter().filter_map(|(p, pr)| pick(p, pr)).collect(),
        }
    }

    /// Who else has `id` selected: `(participant, color)`.
    pub fn selected_by(&self, id: &str) -> Vec<(u32, u32)> {
        let key = engine_collaboration::selection_key(id);
        self.selections().into_iter().filter(|(_, _, sel)| sel.contains(&key)).map(|(p, c, _)| (p, c)).collect()
    }

    /// `(participant, name, connected)` for everyone the host knows.
    pub fn participants(&self) -> Vec<(u32, String, bool)> {
        match &self.side {
            Side::Host { host, .. } => host.participants().into_iter().map(|(p, n, _, up)| (p, n, up)).collect(),
            Side::Guest { .. } => Vec::new(),
        }
    }

    /// Everyone in the session, us included: `(participant, name, connected, color)`.
    /// A guest only knows the others by number.
    pub fn people(&self) -> Vec<(u32, String, bool, u32)> {
        let mut out = Vec::new();
        match &self.side {
            Side::Host { host, .. } => {
                out.push((0, "Host (you)".to_string(), true, color_of(0)));
                for (p, n, _, up) in host.participants() {
                    out.push((p, n, up, color_of(p)));
                }
            }
            Side::Guest { .. } => {
                if let Some(me) = self.participant {
                    out.push((me, "You".to_string(), self.is_connected(), color_of(me)));
                }
                for (p, color, _) in self.selections() {
                    let name = if p == 0 { "Host".to_string() } else { format!("Editor {p}") };
                    out.push((p, name, true, color));
                }
            }
        }
        out
    }

    pub fn is_connected(&self) -> bool {
        match &self.side {
            Side::Host { .. } => true,
            Side::Guest { client, .. } => client.is_connected(),
        }
    }

    /// The last refusal or protocol error, if the session is stuck on one.
    pub fn last_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    // ---- the network ------------------------------------------------------

    /// Move bytes and time. Call once per editor tick.
    pub fn pump(&mut self) -> Pump {
        let now = self.now();
        let mut out = Pump::default();
        let mut forced = false;
        self.glide.lock().now = now;
        if let Some(due) = self.digest_due {
            if now >= due {
                self.digest_due = None;
                if let Side::Host { host, wire, conns, .. } = &mut self.side {
                    let outs = host.broadcast_digest(&self.id);
                    send_all(wire.as_mut(), conns, outs);
                }
            }
        }
        let id = self.id.clone();
        match &mut self.side {
            Side::Host { host, wire, conns, .. } => {
                for c in wire.accept() {
                    host.connect(c);
                    conns.push(c);
                }
                let mut buf = Vec::new();
                for c in conns.clone() {
                    buf.clear();
                    wire.recv(c, &mut buf);
                    for bytes in &buf {
                        let before = host.doc_state(&id);
                        let outs = host.recv(c, bytes, now);
                        send_all(wire.as_mut(), conns, outs);
                        if host.doc_state(&id) != before {
                            out.remote_changed = true;
                        }
                    }
                }
                for c in wire.closed() {
                    conns.retain(|x| *x != c);
                    let outs = host.disconnect(c, now);
                    send_all(wire.as_mut(), conns, outs);
                }
                let outs = host.tick(now);
                send_all(wire.as_mut(), conns, outs);
            }
            Side::Guest { client, wire, hello_sent, was_connected } => {
                if !wire.is_open() {
                    if *hello_sent {
                        client.disconnect();
                        *hello_sent = false;
                    }
                } else {
                    if !*hello_sent {
                        for (lane, bytes) in client.connect() {
                            wire.send(lane, &bytes);
                        }
                        *hello_sent = true;
                    }
                    let mut buf = Vec::new();
                    wire.recv(&mut buf);
                    for bytes in &buf {
                        client.recv(bytes, now);
                    }
                    client.tick(now);
                    for (lane, bytes) in client.poll(now) {
                        wire.send(lane, &bytes);
                    }
                }
                for e in client.take_events() {
                    match e {
                        ClientEvent::Connected { participant, .. } => {
                            self.participant = Some(participant);
                            out.connected = Some(true);
                        }
                        ClientEvent::Disconnected => out.connected = Some(false),
                        ClientEvent::Doc(_, d) => match d {
                            DocEvent::Applied { .. } => out.remote_changed = true,
                            DocEvent::Resynced { .. } | DocEvent::Live => {
                                out.remote_changed = true;
                                forced = true;
                            }
                            DocEvent::Rejected { reject, .. } => {
                                out.rejected.push(reject);
                                out.remote_changed = true;
                                forced = true;
                            }
                            DocEvent::Superseded { .. } => {
                                out.remote_changed = true;
                                forced = true;
                            }
                            DocEvent::Desync => out.resynced = true,
                            _ => {}
                        },
                        ClientEvent::Refused { reason, detail } => {
                            tracing::warn!("shared session refused: {reason:?} ({detail})");
                            out.error = Some(format!("refused: {reason:?} ({detail})"));
                        }
                        ClientEvent::ProtocolError(e) => {
                            tracing::warn!("shared session protocol error: {e:?}");
                            out.error = Some(format!("protocol error: {e:?}"));
                        }
                        ClientEvent::DocUnavailable(d) => {
                            out.error = Some(format!("the host has no document {d:?}"));
                        }
                        _ => {}
                    }
                }
                let now_connected = client.is_connected();
                if *was_connected && !now_connected && out.connected.is_none() {
                    out.connected = Some(false);
                }
                *was_connected = now_connected;
            }
        }
        self.settle_remote_moves(now, forced, &mut out);
        // The others' selections: a signature, so a change is noticed once.
        let presence = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for (p, color, sel) in self.selections() {
                (p, color, sel.len()).hash(&mut h);
                for o in &sel {
                    o.hash(&mut h);
                }
            }
            for (p, _, at, look) in self.views() {
                // Whole centimetres and degrees: a camera that hardly moved is not news.
                (p, (at[0] * 100.0) as i32, (at[1] * 100.0) as i32, (at[2] * 100.0) as i32, (look[0] * 57.3) as i32, (look[1] * 57.3) as i32).hash(&mut h);
            }
            for (p, _, pr) in self.carets_all() {
                (p, pr).hash(&mut h);
            }
            h.finish()
        };
        if presence != self.seen_presence {
            self.seen_presence = presence;
            out.presence_changed = true;
        }
        if out.connected == Some(true) {
            self.error = None;
        }
        if out.error.is_some() {
            self.error = out.error.clone();
        }
        if !self.namespace_set {
            if let Some(p) = self.participant {
                pulsar_scene_model::set_id_namespace(&engine_collaboration::mint_id(p, 0).replace("-0", "-"));
                self.namespace_set = true;
            }
        }
        out
    }

    /// Leave: later ids are minted as before.
    pub fn close(&mut self) {
        if let Side::Guest { client, .. } = &mut self.side {
            client.disconnect();
        }
        if self.namespace_set {
            pulsar_scene_model::set_id_namespace("");
            self.namespace_set = false;
        }
    }

    /// The scene this session edits.
    pub fn scene(&self) -> &LiveScene {
        &self.scene
    }
}

impl Drop for LevelCollab {
    fn drop(&mut self) {
        self.close();
    }
}

fn color_of(pid: u32) -> u32 {
    const PALETTE: [u32; 8] = [0xE5484D, 0x3E63DD, 0x30A46C, 0xF76B15, 0x8E4EC6, 0x12A594, 0xD6409F, 0xAB6400];
    PALETTE[(pid as usize) % PALETTE.len()]
}

fn send_all(wire: &mut dyn HostWire, _conns: &[ConnId], outs: Vec<Out>) {
    for o in outs {
        wire.send(o.conn, o.lane, &o.bytes);
    }
}


/// The nodes of `ids` and everything under them in `world`.
pub fn capture_ids(world: &World, ids: &[String]) -> Capture {
    let mut out = BTreeMap::new();
    let mut stack: Vec<String> = ids.to_vec();
    while let Some(id) = stack.pop() {
        if out.contains_key(&id) {
            continue;
        }
        let Some(node) = crate::scene_edit::collab::node_of(world, &id) else { continue };
        out.insert(id.clone(), node);
        stack.extend(objects::get_children(world, &id));
    }
    Capture(out)
}

impl LevelCollab {
    /// Remember how this session is reached, for the panel to show.
    pub fn set_info(&mut self, endpoint: String, token: String) {
        self.endpoint = endpoint;
        self.token = token;
    }

    /// The join token (the host's; empty for a guest).
    pub fn token(&self) -> &str {
        &self.token
    }

    /// `address:port` hosted or joined.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// One line on where the session stands, for logs and tests.
    pub fn debug_state(&self) -> String {
        match &self.side {
            Side::Host { host, conns, .. } => {
                format!("host: conns {conns:?}, term {}, participants {:?}, doc {:?}", host.term(), host.participants(), host.doc_state(&self.id))
            }
            Side::Guest { client, hello_sent, .. } => {
                let r = client.doc::<SceneDoc>(&self.id);
                format!(
                    "guest: hello_sent {hello_sent}, connected {}, participant {:?}, replica {:?}",
                    client.is_connected(),
                    client.participant(),
                    r.map(|r| (r.is_live(), r.is_syncing(), r.applied_seq(), r.pending_len(), r.stats()))
                )
            }
        }
    }
}

impl LevelCollab {
    /// The editor's world revision as of this tick. A change that no recorded
    /// edit and no remote op explains (a tool that edits the world directly)
    /// makes the host broadcast its state's digest within a second, so a
    /// guest that differs resyncs instead of staying apart for good.
    /// Whether a repairing digest is waiting to go out.
    pub fn digest_pending(&self) -> bool {
        self.digest_due.is_some()
    }

    /// Returns whether the revision moved without a recorded edit or a
    /// remote op to explain it.
    pub fn note_revision(&mut self, revision: u64, remote_changed: bool) -> bool {
        if revision == self.seen_revision {
            return false;
        }
        self.seen_revision = revision;
        let explained = std::mem::take(&mut self.explained) || remote_changed;
        if !explained && self.digest_due.is_none() && matches!(self.side, Side::Host { .. }) {
            self.digest_due = Some(self.now() + 1000);
        }
        !explained
    }

    /// Whether the world itself changed since the last call with nothing in
    /// the session to explain it: a gizmo drag moves objects in the world
    /// without a scene revision, and the others should see it as it happens.
    /// `revision` is the world's own count.
    pub fn note_world(&mut self, revision: u64, remote_changed: bool) -> bool {
        if revision == self.seen_world {
            return false;
        }
        self.seen_world = revision;
        !remote_changed
    }

    /// Most objects the unrecorded-edit scan covers; a larger level keeps only
    /// the host's digest repair.
    const SCAN_LIMIT: usize = 1500;

    /// Share edits that were made to the world without telling the session
    /// (a property editor or a tool that writes the scene directly). Every
    /// object's node is kept as the session last knew it; `unexplained` (see
    /// [`Self::note_revision`]) arms a scan a moment later, which records the
    /// difference as one edit, undoable like any other. Call once per tick,
    /// after [`Self::note_revision`].
    pub fn settle(&mut self, world: &World, unexplained: bool, remote_changed: bool) {
        let live = match &self.side {
            Side::Host { .. } => true,
            Side::Guest { client, .. } => client.doc::<SceneDoc>(&self.id).is_some_and(|r| r.is_live()),
        };
        if !live {
            return;
        }
        let now = self.now();
        if remote_changed || self.shadow_stale || self.shadow.is_none() {
            // What the others did is already in the session; start over from
            // the scene as it is.
            self.shadow = self.capture_scan(world);
            self.shadow_stale = false;
            self.scan_due = None;
            return;
        }
        if unexplained && self.scan_due.is_none() {
            self.scan_due = Some(now + self.scan_gap.max(60));
        }
        let Some(due) = self.scan_due else { return };
        if now < due {
            return;
        }
        self.scan_due = None;
        self.stats.scans += 1;
        let started = Instant::now();
        let (Some(before), Some(after)) = (self.shadow.clone(), self.capture_scan(world)) else { return };
        if before.0 == after.0 {
            return;
        }
        if let Err(error) = self.record_streaming(&before, &after) {
            tracing::warn!("a direct edit was not accepted: {error:?}");
        }
        // Spend at most a tenth of the editor's time on this: a bigger level
        // is scanned less often.
        self.scan_gap = (started.elapsed().as_millis() as u64).saturating_mul(10);
        // The edit is already in the world; it must not count as unexplained again.
        self.explained = false;
        self.shadow = Some(after);
    }

    /// [`Self::capture_everything`], with an object other people are moving
    /// taken at the place the authority has it, not where the world shows it
    /// on its way there: the scan must not share the easing as an edit.
    fn capture_scan(&self, world: &World) -> Option<Capture> {
        let mut cap = Self::capture_everything(world)?;
        for (id, transform) in self.glide.lock().authoritative() {
            if let Some(map) = cap.0.get_mut(id).and_then(Value::as_object_mut) {
                map.insert("transform".into(), transform.clone());
            }
        }
        Some(cap)
    }

    fn capture_everything(world: &World) -> Option<Capture> {
        let ids: Vec<String> = objects::get_all_objects(world).into_iter().map(|o| o.id).collect();
        (ids.len() <= Self::SCAN_LIMIT).then(|| capture_ids(world, &ids))
    }
}

/// Most objects whose poses one tick streams; a bigger selection is left to the
/// final edit (and the scan), not sampled.
const STREAM_MAX_OBJECTS: usize = 256;
/// Objects per streamed op (three edits each, an op holds 256).
const STREAM_CHUNK: usize = 80;
/// Shortest gap between two samples of one drag.
const STREAM_GAP_MS: u64 = 16;
/// Unacknowledged ops after which a guest stops sampling (the next sample
/// carries the newest pose, so nothing is lost by waiting).
const STREAM_BACKLOG: usize = 24;
/// Shortest gap between two "the scene changed" notices while objects move.
const NOTICE_GAP_MS: u64 = 100;

impl LevelCollab {
    /// After the network was read: classify what the others did to the scene,
    /// ease their moves into the world and keep what the session believes (the
    /// scan's shadow, the stream's baselines) in step without capturing anything whole.
    fn settle_remote_moves(&mut self, now: u64, forced: bool, out: &mut Pump) {
        let (enabled, remote) = {
            let mut g = self.glide.lock();
            (g.enabled, g.take_remote())
        };
        let mut moved_now = false;
        if enabled && out.remote_changed && !forced && !remote.structural && !remote.moved.is_empty() {
            // Only transforms moved. The scan's shadow follows them one object at a time.
            out.moves_only = true;
            moved_now = true;
            for (id, transform) in &remote.moved {
                self.sent.remove(id);
                if let Some(node) = self.shadow.as_mut().and_then(|s| s.0.get_mut(id)).and_then(Value::as_object_mut) {
                    node.insert("transform".into(), transform.clone());
                }
            }
        } else if out.remote_changed {
            self.sent.clear();
        }
        if moved_now {
            // The editor is told at a gentler pace than the world moves.
            out.remote_changed = false;
            self.notice_owed = true;
        }
        let written = {
            let mut g = self.glide.lock();
            if g.active() > 0 {
                self.scene.with_world_mut(|w| g.step(now, w))
            } else {
                0
            }
        };
        let gliding = self.glide.lock().active() > 0;
        if self.was_gliding && !gliding {
            // The last object arrived at its exact place: one more notice so panels show it.
            self.notice_owed = true;
        }
        self.was_gliding = gliding;
        out.remote_moves = moved_now || written > 0;
        if out.remote_changed {
            self.notice_owed = false;
            self.notice_sent = now;
        } else if self.notice_owed && now >= self.notice_sent + NOTICE_GAP_MS {
            self.notice_owed = false;
            self.notice_sent = now;
            out.remote_changed = true;
            out.moves_only = true;
        }
    }

    /// Share the movement of the objects in `selected` while it happens: a
    /// gizmo drag moves them in the world, and this sends their new poses at
    /// most once per [`STREAM_GAP_MS`] as ops that are not undo steps. The
    /// drag's end is still recorded as one edit ([`Self::record`]).
    ///
    /// Cost per call: one transform read for each selected object (at most
    /// [`STREAM_MAX_OBJECTS`]); a node is read whole only the first time an
    /// object is seen, and a pose that did not change costs nothing more. Returns
    /// whether a selected object is moving, which explains the world's revision
    /// changing (see [`Self::note_world`]).
    pub fn stream_moves(&mut self, selected: &[String]) -> bool {
        let live = match &self.side {
            Side::Host { .. } => true,
            Side::Guest { client, .. } => client.doc::<SceneDoc>(&self.id).is_some_and(|r| r.is_live()),
        };
        if !live || selected.is_empty() || selected.len() > STREAM_MAX_OBJECTS {
            self.sent.clear();
            return false;
        }
        let keep: HashSet<&str> = selected.iter().map(String::as_str).collect();
        self.sent.retain(|id, _| keep.contains(id.as_str()));
        let mut baselines: Vec<(String, Transform, Value)> = Vec::new();
        let mut moved: Vec<(String, Transform)> = Vec::new();
        {
            let g = self.glide.lock();
            let sent = &self.sent;
            self.scene.with_world(|w| {
                for id in selected {
                    if g.is_gliding(id) {
                        continue;
                    }
                    let Some(entity) = w.entity_for(id) else { continue };
                    let Some(now_t) = w.get::<Transform>(entity).copied() else { continue };
                    match sent.get(id) {
                        Some((before, _)) if *before == now_t => {}
                        Some(_) => moved.push((id.clone(), now_t)),
                        None => {
                            if let Some(node) = crate::scene_edit::collab::node_of(w, id) {
                                baselines.push((id.clone(), now_t, node));
                            }
                        }
                    }
                }
            });
        }
        for (id, t, node) in baselines {
            self.sent.insert(id, (t, node));
        }
        if moved.is_empty() {
            return false;
        }
        let now = self.now();
        if now < self.stream_next {
            return true;
        }
        if let Side::Guest { client, .. } = &self.side {
            if client.doc::<SceneDoc>(&self.id).is_some_and(|r| r.pending_len() > STREAM_BACKLOG) {
                self.stats.held_back += 1;
                return true;
            }
        }
        let mut chunks = 0u64;
        for chunk in moved.chunks(STREAM_CHUNK) {
            let (mut before, mut after) = (BTreeMap::new(), BTreeMap::new());
            let mut next: Vec<(String, Transform, Value)> = Vec::with_capacity(chunk.len());
            for (id, t) in chunk {
                let Some((_, node)) = self.sent.get(id) else { continue };
                let mut new_node = node.clone();
                if let Some(map) = new_node.as_object_mut() {
                    map.insert("transform".into(), serde_json::to_value(crate::scene_edit::Transform::from(*t)).unwrap_or(Value::Null));
                }
                before.insert(id.clone(), node.clone());
                after.insert(id.clone(), new_node.clone());
                next.push((id.clone(), *t, new_node));
            }
            match self.record_streaming(&Capture(before), &Capture(after)) {
                Ok(()) => {
                    chunks += 1;
                    self.stats.ops += 1;
                    self.stats.poses += next.len() as u64;
                    for (id, t, node) in next {
                        self.sent.insert(id, (t, node));
                    }
                }
                Err(error) => {
                    tracing::debug!("a streamed move was not taken: {error:?}");
                    break;
                }
            }
        }
        self.stream_next = now + STREAM_GAP_MS * chunks.max(1);
        true
    }
}

/// A short stable number for a field's name.
fn field_id(name: &str) -> u16 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ u32::from(b)).wrapping_mul(16777619);
    }
    (h ^ (h >> 16)) as u16
}

impl LevelCollab {
    /// Every other participant's focused field and caret (for change detection).
    fn carets_all(&self) -> Vec<(u32, u32, (u16, u32))> {
        let all: Vec<(u32, Presence)> = match &self.side {
            Side::Guest { client, .. } => client
                .doc::<SceneDoc>(&self.id)
                .map(|r| r.presences().map(|(p, pr)| (p, pr.clone())).collect())
                .unwrap_or_default(),
            Side::Host { host, .. } => host.presences(&self.id).into_iter().map(|(p, pr)| (p, pr.clone())).collect(),
        };
        all.into_iter()
            .filter_map(|(p, pr)| Some((p, pr.color, (pr.focus?.field, pr.caret?.1))))
            .collect()
    }
}
