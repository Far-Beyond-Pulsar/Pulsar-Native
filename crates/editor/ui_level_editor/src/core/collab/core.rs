//! The net thread's side of a shared session: everything that is not the
//! frame loop.
//!
//! [`NetCore`] is sans-IO and steppable: [`NetCore::step`] drains the commands
//! the UI queued, moves bytes through the wire, runs the authority or replica,
//! sends and receives the lossy pose stream, interpolates other people's
//! drags into the world, and finds the local edits nobody recorded. The thread
//! in `mod.rs` calls it in a loop; a test calls it by hand on a clock it sets.
//!
//! It works on the one world (`SharedScene`) through short locks and the
//! scene's change journals. It owns no copy of the scene, never touches the
//! editor state or GPUI, and tells the UI only through [`Shared`].
//!
//! Layers: `pulsar_state_sync` carries the hot numeric state (poses:
//! quantised, delta-coded against acknowledged baselines, lossy lane);
//! `collab` plus `engine_collaboration` carry the structural path (JSON edits,
//! reliable, ordered, authority-checked). This file decides which edit takes
//! which path.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collab::host::Out;
use collab::{
    Client, ClientEvent, DocEvent, DocumentAdapter, DocumentId, Host, HostConfig, Limits,
    LocalError, Presence, Role,
};
use engine_backend::scene::SceneWorldExt as _;
use engine_collaboration::{
    plugin_changes, ApplyScope, Edit, PluginChange, SceneAdapter, SceneBackend, SceneOp, SceneUndo,
};
use engine_fs::sync_status::SyncStatusStore;
use parking_lot::Mutex;
use pulsar_scene_model::{hierarchy_transform::write_transforms, Transform, TransformValue};
use pulsar_scenedb::World;
use pulsar_state_sync::{Endpoint, Interp, InterpConfig, Schema};
use serde_json::Value;

use super::shared::{Cmd, OutBox, Shared, Snapshot};
use super::watch::{Dirty, Watch};
use super::{capture_ids, color_of, field_id, tags, Capture, ClientWire, HostWire, TokenAuth};
use crate::scene_edit::collab::{move_planned, node_of, write_planned, LiveScene};
use crate::scene_edit::objects;

/// The adapter the session replicates: the live world, behind the watcher.
pub type SceneDoc = SceneAdapter<WatchedScene>;

/// Gap between two pose frames of a drag (60 Hz).
const POSE_GAP_US: u64 = 16_667;
/// Most objects streamed at once; a bigger selection is committed, not sampled.
const MAX_STREAMING: usize = 256;
/// Datagram budget of one pose frame (under a typical path MTU).
const POSE_FRAME_BYTES: usize = 1000;
/// Pose frames one step may send to one peer.
const POSE_FRAMES_PER_STEP: usize = 6;
/// How long a changed transform may sit without a recorded edit before it is
/// committed as an op of its own.
const COMMIT_QUIET_US: u64 = 300_000;
/// How long other edits (a name being typed) are merged before they are sent.
const EDIT_QUIET_US: u64 = 120_000;
/// Digests are not compared while anything moves, and this long after.
const DIGEST_QUIET_US: u64 = 600_000;
/// Longest wait for the scene lock before a write is left for the next step.
const LOCK_WAIT: Duration = Duration::from_millis(2);
/// The most often the others' moving objects are written into the world: each
/// write takes the scene lock the renderer needs every frame, and a step runs
/// about 2000 times a second, far past any display. 8 ms is 125 writes a second.
const INTERP_GAP_US: u64 = 8_000;
/// Commands handled in one step.
const CMD_PER_STEP: usize = 256;
const PING_EVERY_US: u64 = 500_000;
/// Presence is compared at most this often when nothing arrived.
const PRESENCE_CHECK_US: u64 = 50_000;

pub(super) fn lanes_of(t: &TransformValue) -> [f64; 9] {
    [
        t.position[0],
        t.position[1],
        t.position[2],
        f64::from(t.rotation[0]),
        f64::from(t.rotation[1]),
        f64::from(t.rotation[2]),
        f64::from(t.scale[0]),
        f64::from(t.scale[1]),
        f64::from(t.scale[2]),
    ]
}

pub(super) fn transform_of(v: &[f64]) -> TransformValue {
    TransformValue {
        position: [v[0], v[1], v[2]],
        rotation: [v[3] as f32, v[4] as f32, v[5] as f32],
        scale: [v[6] as f32, v[7] as f32, v[8] as f32],
    }
}

/// State the adapter's backend and the net loop both touch.
pub struct PoseState {
    pub interp: Interp<String>,
    /// What interpolation last wrote for an object: a world that differs was
    /// written by someone else, and theirs wins.
    pub shown: HashMap<String, TransformValue>,
    /// A remote op that was more than a move was applied since the last look.
    pub structural_applied: bool,
    /// Any remote op was applied since the host last looked.
    pub remote_applied: bool,
    /// What takes back the plugin changes applied since the host's undo
    /// cleared it: no capture of nodes says them.
    pub plugin_inverses: Vec<Edit>,
}

/// The live world as the adapter's backend, with the watcher kept honest: a
/// write of the session's own is not read back as a local edit, and an exact
/// value from the authority ends the interpolation of that object.
pub struct WatchedScene {
    inner: LiveScene,
    watch: Arc<Mutex<Watch>>,
    poses: Arc<Mutex<PoseState>>,
}

impl WatchedScene {
    fn new(inner: LiveScene, watch: Arc<Mutex<Watch>>, poses: Arc<Mutex<PoseState>>) -> Self {
        WatchedScene {
            inner,
            watch,
            poses,
        }
    }

    fn drop_pose(&self, id: &str) {
        let mut p = self.poses.lock();
        p.interp.forget(&id.to_string());
        p.shown.remove(id);
    }
}

impl SceneBackend for WatchedScene {
    fn ids(&self) -> Vec<String> {
        self.inner.ids()
    }
    fn read(&self, id: &str) -> Option<Value> {
        self.inner.read(id)
    }
    fn children(&self, id: &str) -> Vec<String> {
        self.inner.children(id)
    }
    fn write(&mut self, id: &str, node: &Value) -> Result<(), String> {
        self.drop_pose(id);
        let watch = Arc::clone(&self.watch);
        // Compared under the read lock; only the differences hold the write lock.
        self.inner
            .plan_write(id, node)
            .and_then(|plan| {
                // A move is written beside the frame: the write is marked as
                // this thread's own, not discarded, so a local move made at the
                // same time is still seen.
                let moved = self.inner.with_world(|w| {
                    let mut watch = watch.lock();
                    let now = watch.now_us;
                    watch.collect(w, now);
                    let r = move_planned(w, id, node, &plan)?;
                    watch.data.forget_object(id);
                    Some(r.map(|moved| watch.expect_moved(w, &moved)))
                });
                if let Some(done) = moved {
                    return done;
                }
                self.inner.with_world_mut(|w| {
                    let mut watch = watch.lock();
                    watch.data.forget_object(id);
                    let now = watch.now_us;
                    watch.collect(w, now);
                    let r = write_planned(w, id, node, plan);
                    watch.discard(w);
                    r
                })
            })
            .inspect_err(|reason| {
                tracing::warn!(
                    object = id,
                    "a collaborative edit could not be written: {reason}"
                )
            })
    }
    fn remove(&mut self, id: &str) -> bool {
        self.drop_pose(id);
        let watch = Arc::clone(&self.watch);
        self.inner.with_world_mut(|w| {
            let mut watch = watch.lock();
            watch.data.forget_object(id);
            let now = watch.now_us;
            watch.collect(w, now);
            let r = objects::remove_object(w, id);
            watch.discard(w);
            r
        })
    }
    fn clear(&mut self) {
        {
            let mut p = self.poses.lock();
            p.interp = Interp::new(Schema::transform(), InterpConfig::default());
            p.shown.clear();
        }
        let watch = Arc::clone(&self.watch);
        self.inner.with_world_mut(|w| {
            let mut watch = watch.lock();
            watch.data.clear();
            let now = watch.now_us;
            watch.collect(w, now);
            objects::clear(w);
            watch.discard(w);
        });
    }
    fn len(&self) -> usize {
        self.inner.len()
    }
    fn siblings(&self, id: &str) -> Vec<String> {
        self.inner.siblings(id)
    }
    fn place(&mut self, id: &str, after: Option<&str>) -> Result<(), String> {
        let watch = Arc::clone(&self.watch);
        let id = id.to_string();
        self.inner.with_world_mut(|w| {
            let mut watch = watch.lock();
            let now = watch.now_us;
            watch.collect(w, now);
            let r = crate::scene_edit::collab::place_after(w, &id, after);
            watch.discard(w);
            r
        })
    }
    fn order_hash(&self) -> u64 {
        self.inner.order_hash()
    }
    fn plugin_apply(&mut self, id: &str, kind: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        let watch = Arc::clone(&self.watch);
        let inverse = self.inner.with_world_mut(|w| {
            let mut watch = watch.lock();
            let now = watch.now_us;
            watch.collect(w, now);
            let r = crate::scene_edit::collab::apply_shared(w, id, kind, data);
            watch.discard(w);
            r
        })?;
        if !inverse.is_empty() {
            self.poses.lock().plugin_inverses.push(Edit::Plugin {
                id: id.to_string(),
                kind: kind.to_string(),
                data: inverse.clone(),
            });
        }
        Ok(inverse)
    }
    fn plugin_state(&self) -> Vec<(String, String, Vec<u8>)> {
        self.inner.plugin_state()
    }
    fn applying(&mut self, scope: Option<ApplyScope>) {
        if let Some(s) = scope {
            if s.remote {
                let mut p = self.poses.lock();
                p.remote_applied = true;
                p.structural_applied |= !s.transform_only;
            }
        }
    }
}

pub(super) enum Side {
    Host {
        host: Box<Host>,
        wire: Box<dyn HostWire>,
        conns: Vec<collab::host::ConnId>,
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

struct Streaming {
    changed: bool,
    last_change_us: u64,
}

pub struct NetCore {
    pub(super) shared: Arc<Shared>,
    cmd_rx: Receiver<Cmd>,
    pub(super) side: Side,
    id: DocumentId,
    scene: LiveScene,
    started: Instant,
    clock_ms: Option<u64>,
    participant: Option<u32>,
    namespace_set: bool,
    /// Orders this session against others that named the same world's ids.
    namespace_owner: u64,
    local_gen: u64,
    my_view: Option<([f32; 3], [f32; 2])>,
    my_selection: Vec<String>,
    my_caret: Option<(String, String, usize)>,
    presence_dirty: bool,
    host_presence_at: u64,
    presence_checked: u64,
    seen_presence: (u64, u64, u64),
    marks_due: bool,
    digest_due: Option<u64>,
    quiet_until_us: u64,
    error: Option<String>,
    watch: Arc<Mutex<Watch>>,
    poses: Arc<Mutex<PoseState>>,
    eps: BTreeMap<u32, Endpoint<String>>,
    streaming: HashMap<String, Streaming>,
    next_pose_us: u64,
    next_interp_us: u64,
    next_ping_us: u64,
    snap_dirty: bool,
    snap_at: u64,
    frame: Vec<u8>,
    color: Option<u32>,
    name: String,
    closed: bool,
    pub(super) last_busy: bool,
    /// While it refuses edits, nothing of this editor's own is sent.
    pub(super) gate: Option<&'static SyncStatusStore>,
}

impl NetCore {
    fn build(
        shared: Arc<Shared>,
        cmd_rx: Receiver<Cmd>,
        side: Side,
        id: DocumentId,
        scene: LiveScene,
        participant: Option<u32>,
        watch: Arc<Mutex<Watch>>,
        poses: Arc<Mutex<PoseState>>,
    ) -> Self {
        NetCore {
            shared,
            cmd_rx,
            side,
            id,
            scene,
            started: Instant::now(),
            clock_ms: None,
            participant,
            namespace_set: false,
            namespace_owner: pulsar_scene_model::new_id_namespace_owner(),
            local_gen: 0,
            my_view: None,
            my_selection: Vec::new(),
            my_caret: None,
            presence_dirty: false,
            host_presence_at: 0,
            presence_checked: 0,
            seen_presence: (0, 0, 0),
            marks_due: false,
            digest_due: None,
            quiet_until_us: 0,
            error: None,
            watch,
            poses,
            eps: BTreeMap::new(),
            streaming: HashMap::new(),
            next_pose_us: 0,
            next_interp_us: 0,
            next_ping_us: 0,
            snap_dirty: true,
            snap_at: 0,
            frame: Vec::with_capacity(2048),
            color: None,
            name: String::new(),
            closed: false,
            last_busy: false,
            gate: None,
        }
    }

    fn parts(scene: &LiveScene) -> (Arc<Mutex<Watch>>, Arc<Mutex<PoseState>>, WatchedScene) {
        let watch = Arc::new(Mutex::new(Watch::default()));
        let poses = Arc::new(Mutex::new(PoseState {
            interp: Interp::new(Schema::transform(), InterpConfig::default()),
            shown: HashMap::new(),
            structural_applied: false,
            remote_applied: false,
            plugin_inverses: Vec::new(),
        }));
        let backend = WatchedScene::new(scene.clone(), Arc::clone(&watch), Arc::clone(&poses));
        (watch, poses, backend)
    }

    pub(super) fn host(
        shared: Arc<Shared>,
        cmd_rx: Receiver<Cmd>,
        scene: LiveScene,
        level: &str,
        token: &str,
        wire: Box<dyn HostWire>,
    ) -> Self {
        let id = super::doc_id(level);
        let mut cfg = HostConfig::new(Vec::new());
        // A digest hashes the whole scene: one per few seconds of edits, not one a second.
        cfg.digest_every = 256;
        let mut host = Host::new(
            cfg,
            Box::new(TokenAuth {
                token: token.as_bytes().to_vec(),
                role: Role::Editor,
            }),
        );
        let (watch, poses, backend) = Self::parts(&scene);
        host.add_doc(id.clone(), SceneAdapter::new(backend, tags()))
            .expect("a fresh host takes its document");
        let side = Side::Host {
            host: Box::new(host),
            wire,
            conns: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
        };
        Self::build(shared, cmd_rx, side, id, scene, Some(0), watch, poses)
    }

    pub(super) fn guest(
        shared: Arc<Shared>,
        cmd_rx: Receiver<Cmd>,
        scene: LiveScene,
        level: &str,
        name: &str,
        token: &str,
        wire: Box<dyn ClientWire>,
    ) -> Self {
        let id = super::doc_id(level);
        let mut client =
            Client::new(name, Vec::new(), Limits::default()).with_auth(token.as_bytes().to_vec());
        let (watch, poses, backend) = Self::parts(&scene);
        client.add_doc(id.clone(), SceneAdapter::new(backend, tags()));
        let side = Side::Guest {
            client: Box::new(client),
            wire,
            hello_sent: false,
            was_connected: false,
        };
        Self::build(shared, cmd_rx, side, id, scene, None, watch, poses)
    }

    /// The name this participant shows itself by.
    pub(super) fn set_name(&mut self, name: String) {
        self.name = name;
        self.presence_dirty = true;
        self.snap_dirty = true;
    }

    /// The colour this participant shows itself in.
    pub(super) fn set_color(&mut self, color: u32) {
        self.color = Some(color);
        self.presence_dirty = true;
        self.snap_dirty = true;
    }

    /// Time from a clock set by hand (tests), or the real one.
    pub(super) fn set_clock(&mut self, ms: Option<u64>) {
        self.clock_ms = ms;
    }

    fn refuses_edits(&self) -> bool {
        self.gate.is_some_and(|store| !store.may_edit())
    }

    fn now_us(&self) -> u64 {
        match self.clock_ms {
            Some(ms) => ms * 1000,
            None => self.started.elapsed().as_micros() as u64,
        }
    }

    pub(super) fn is_live(&self) -> bool {
        match &self.side {
            Side::Host { .. } => true,
            Side::Guest { client, .. } => client
                .doc::<SceneDoc>(&self.id)
                .is_some_and(|r| r.is_live()),
        }
    }

    fn out(&self, f: impl FnOnce(&mut OutBox)) {
        f(&mut self.shared.out.lock());
    }

    // ---- the step -----------------------------------------------------------

    /// One pass. Returns whether anything happened (the loop idles when not).
    pub(super) fn step(&mut self) -> bool {
        profiling::profile_scope!("collab::net::tick");
        let t0 = Instant::now();
        let now_us = self.now_us();
        let now = now_us / 1000;
        self.watch.lock().now_us = now_us;
        let mut busy = false;
        busy |= self.drain_commands(now, now_us);
        busy |= self.protocol(now, now_us);
        self.flush_presence(now_us);
        busy |= self.detect_local(now, now_us);
        busy |= self.send_poses(now, now_us);
        busy |= self.interpolate(now_us);
        self.marks();
        self.publish(now_us);
        let c = &self.shared.counters;
        c.steps.fetch_add(1, Relaxed);
        let took = t0.elapsed().as_micros() as u64;
        c.last_step_us.store(took, Relaxed);
        c.max_step_us.fetch_max(took, Relaxed);
        if !self.shared.out.lock().is_empty() {
            self.shared.wake_ui();
        }
        self.last_busy = busy;
        busy
    }

    /// Publish the snapshot now (manual mode, after a direct call).
    pub(super) fn refresh(&mut self) {
        self.snap_dirty = true;
        let n = self.now_us();
        self.publish(n);
    }

    /// Whether the loop should keep spinning (something is moving or owed).
    pub(super) fn wants_fast(&self) -> bool {
        self.last_busy
            || !self.streaming.is_empty()
            || self.poses.lock().interp.active() > 0
            || self.eps.values().any(|e| e.due(self.now_us()))
    }

    fn drain_commands(&mut self, now: u64, now_us: u64) -> bool {
        let mut any = false;
        for _ in 0..CMD_PER_STEP {
            let Ok(cmd) = self.cmd_rx.try_recv() else {
                break;
            };
            self.shared.counters.queue_depth.fetch_sub(1, Relaxed);
            any = true;
            match cmd {
                Cmd::Record {
                    before,
                    after,
                    undoable,
                } => {
                    let _ = self.record_cmd(&before, &after, undoable, now, now_us);
                }
                Cmd::Plugin(changes) => {
                    if let Err(e) = self.record_plugin(changes, now) {
                        tracing::warn!("a shared plugin edit was not accepted: {e:?}");
                        self.out(|o| o.error = Some(format!("an edit was not accepted: {e:?}")));
                    }
                    self.snap_dirty = true;
                }
                Cmd::Undo => {
                    if let Err(e) = self.undo_step(true, now) {
                        tracing::warn!("shared undo was not accepted: {e:?}");
                    }
                    self.snap_dirty = true;
                }
                Cmd::Redo => {
                    if let Err(e) = self.undo_step(false, now) {
                        tracing::warn!("shared redo was not accepted: {e:?}");
                    }
                    self.snap_dirty = true;
                }
                Cmd::Color(color) => self.set_color(color),
                Cmd::Name(name) => self.set_name(name),
                Cmd::Close => self.close(),
            }
        }
        any
    }

    /// A recorded edit covers what the watcher saw of the same objects.
    pub(super) fn record_cmd(
        &mut self,
        before: &Capture,
        after: &Capture,
        undoable: bool,
        now: u64,
        now_us: u64,
    ) -> Result<(), LocalError> {
        let ids: Vec<String> = before.0.keys().chain(after.0.keys()).cloned().collect();
        {
            let scene = self.scene.clone();
            let mut w = self.watch.lock();
            scene.with_world(|world| w.collect(world, now_us));
            w.forget(&ids);
        }
        for id in &ids {
            self.streaming.remove(id);
        }
        if self.refuses_edits() {
            return Ok(());
        }
        let r = self.record_with(before, after, undoable, now);
        if let Err(e) = &r {
            tracing::warn!("a shared edit was not accepted: {e:?}");
            self.out(|o| o.error = Some(format!("an edit was not accepted: {e:?}")));
        }
        self.snap_dirty = true;
        r
    }

    pub(super) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Side::Guest { client, .. } = &mut self.side {
            client.disconnect();
        }
        if self.namespace_set {
            let owner = self.namespace_owner;
            self.scene
                .with_world(|w| pulsar_scene_model::clear_id_namespace(w, owner));
            self.namespace_set = false;
        }
        self.shared.stop.store(true, Relaxed);
    }

    // ---- recorded edits -------------------------------------------------------

    fn record_with(
        &mut self,
        before: &Capture,
        after: &Capture,
        undoable: bool,
        now: u64,
    ) -> Result<(), LocalError> {
        profiling::profile_scope!("collab::net::record");
        let id = self.id.clone();
        match &mut self.side {
            Side::Host {
                host,
                wire,
                undo,
                redo,
                ..
            } => {
                let Some(doc) = host.doc::<SceneDoc>(&id) else {
                    return Ok(());
                };
                let Some((op, u)) = doc.local_change(&before.0, &after.0) else {
                    if let Some(why) = doc.unsendable(&before.0, &after.0) {
                        tracing::warn!("an edit is too large to share: {why}");
                        self.shared.out.lock().error =
                            Some(format!("an edit was too large to share: {why}"));
                    }
                    return Ok(());
                };
                let inverse = doc.inverse(&op, &u);
                match host.submit_local_applied::<SceneDoc>(&id, op, now) {
                    Ok((outs, _)) => {
                        self.shared.counters.ops_out.fetch_add(1, Relaxed);
                        send_all(wire.as_mut(), &self.shared, outs);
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
                let Some(replica) = client.doc_mut::<SceneDoc>(&id) else {
                    return Ok(());
                };
                let Some((op, u)) = replica.doc().local_change(&before.0, &after.0) else {
                    if let Some(why) = replica.doc().unsendable(&before.0, &after.0) {
                        tracing::warn!("an edit is too large to share: {why}");
                        self.shared.out.lock().error =
                            Some(format!("an edit was too large to share: {why}"));
                    }
                    return Ok(());
                };
                self.shared.counters.ops_out.fetch_add(1, Relaxed);
                if undoable {
                    replica.local_applied(op, u, now).map(drop)
                } else {
                    replica.local_applied_streaming(op, u, now).map(drop)
                }
            }
        }
    }

    /// Share changes a plugin already made to the world, as one undo step.
    pub(super) fn record_plugin(
        &mut self,
        changes: Vec<PluginChange>,
        now: u64,
    ) -> Result<(), LocalError> {
        if self.refuses_edits() {
            return Ok(());
        }
        let id = self.id.clone();
        let (op, u) = plugin_changes(changes);
        match &mut self.side {
            Side::Host {
                host,
                wire,
                undo,
                redo,
                ..
            } => {
                let Some(doc) = host.doc::<SceneDoc>(&id) else {
                    return Ok(());
                };
                let inverse = doc.inverse(&op, &u);
                let (outs, _) = host.submit_local_applied::<SceneDoc>(&id, op, now)?;
                self.shared.counters.ops_out.fetch_add(1, Relaxed);
                send_all(wire.as_mut(), &self.shared, outs);
                redo.clear();
                if let Some(inverse) = inverse {
                    undo.push(inverse);
                    if undo.len() > 256 {
                        undo.remove(0);
                    }
                }
                Ok(())
            }
            Side::Guest { client, .. } => {
                let Some(replica) = client.doc_mut::<SceneDoc>(&id) else {
                    return Ok(());
                };
                self.shared.counters.ops_out.fetch_add(1, Relaxed);
                replica.local_applied(op, u, now).map(drop)
            }
        }
    }

    /// [`Self::record_plugin`] on this core's own clock (manual mode).
    pub(super) fn record_plugin_now(&mut self, changes: Vec<PluginChange>) {
        let now = self.now_us() / 1000;
        if let Err(e) = self.record_plugin(changes, now) {
            tracing::warn!("a shared plugin edit was not accepted: {e:?}");
        }
        self.refresh();
    }

    /// [`Self::record_cmd`] on this core's own clock (manual mode).
    pub(super) fn record_now(
        &mut self,
        before: &Capture,
        after: &Capture,
        undoable: bool,
    ) -> Result<(), LocalError> {
        let us = self.now_us();
        let r = self.record_cmd(before, after, undoable, us / 1000, us);
        self.refresh();
        r
    }

    pub(super) fn undo_now(&mut self, undo: bool) -> Result<bool, LocalError> {
        let now = self.now_us() / 1000;
        let r = self.undo_step(undo, now);
        self.refresh();
        r
    }

    pub(super) fn undo_step(&mut self, undo: bool, now: u64) -> Result<bool, LocalError> {
        profiling::profile_scope!("collab::net::undo");
        if self.refuses_edits() {
            return Ok(false);
        }
        let id = self.id.clone();
        let scene = self.scene.clone();
        let done = match &mut self.side {
            Side::Host {
                host,
                wire,
                undo: us,
                redo: rs,
                ..
            } => {
                let (from, to) = if undo { (us, rs) } else { (rs, us) };
                let Some(op) = from.pop() else {
                    return Ok(false);
                };
                let ids = op.object_ids();
                let before = scene.with_world(|w| capture_ids(w, &ids));
                // What a plugin's change is taken back by comes from applying it.
                self.poses.lock().plugin_inverses.clear();
                match host.submit_local::<SceneDoc>(&id, op, now) {
                    Ok((outs, _)) => {
                        send_all(wire.as_mut(), &self.shared, outs);
                        let after = scene.with_world(|w| capture_ids(w, &ids));
                        let mut back = host
                            .doc::<SceneDoc>(&id)
                            .and_then(|d| d.local_change(&after.0, &before.0))
                            .map_or_else(Vec::new, |(op, _)| op.0);
                        let mut inverses = std::mem::take(&mut self.poses.lock().plugin_inverses);
                        inverses.reverse();
                        back.extend(inverses);
                        if !back.is_empty() {
                            to.push(SceneOp(back));
                        }
                        true
                    }
                    Err(r) => return Err(r.into()),
                }
            }
            Side::Guest { client, .. } => {
                let Some(r) = client.doc_mut::<SceneDoc>(&id) else {
                    return Ok(false);
                };
                if undo {
                    r.undo(now)?
                } else {
                    r.redo(now)?
                }
            }
        };
        if done {
            self.out(|o| o.structural = true);
        }
        self.snap_dirty = true;
        Ok(done)
    }

    // ---- the protocol --------------------------------------------------------

    fn protocol(&mut self, now: u64, now_us: u64) -> bool {
        let mut busy = false;
        let id = self.id.clone();
        if let Some(due) = self.digest_due {
            if now_us >= due && now_us >= self.quiet_until_us {
                self.digest_due = None;
                if let Side::Host { host, wire, .. } = &mut self.side {
                    let outs = host.broadcast_digest(&id);
                    send_all(wire.as_mut(), &self.shared, outs);
                }
            }
        }
        let moving = !self.streaming.is_empty() || self.poses.lock().interp.active() > 0;
        if moving {
            self.quiet_until_us = now_us + DIGEST_QUIET_US;
        }
        let quiet = now_us < self.quiet_until_us;
        let mut pose_in: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut flags = OutBox::default();
        let mut changed_snapshot = false;
        let counters = &self.shared.counters;
        match &mut self.side {
            Side::Host {
                host, wire, conns, ..
            } => {
                for c in wire.accept() {
                    host.connect(c);
                    conns.push(c);
                    busy = true;
                }
                let mut buf = Vec::new();
                for c in conns.clone() {
                    buf.clear();
                    {
                        profiling::profile_scope!("collab::net::recv");
                        wire.recv(c, &mut buf);
                    }
                    for bytes in &buf {
                        busy = true;
                        counters.bytes_in.fetch_add(bytes.len() as u64, Relaxed);
                        self.poses.lock().remote_applied = false;
                        let outs = {
                            profiling::profile_scope!("collab::net::decode");
                            host.recv(c, bytes, now)
                        };
                        send_all(wire.as_mut(), &self.shared, outs);
                        // Not `doc_state`: that hashes the whole scene.
                        if std::mem::take(&mut self.poses.lock().remote_applied) {
                            flags.moves = true;
                            counters.ops_in.fetch_add(1, Relaxed);
                        }
                    }
                }
                for c in wire.closed() {
                    conns.retain(|x| *x != c);
                    let outs = host.disconnect(c, now);
                    send_all(wire.as_mut(), &self.shared, outs);
                    changed_snapshot = true;
                }
                {
                    profiling::profile_scope!("collab::net::host_step");
                    let outs = host.tick(now);
                    send_all(wire.as_mut(), &self.shared, outs);
                }
                for p in host.take_poses() {
                    pose_in.push((p.from, p.data));
                }
            }
            Side::Guest {
                client,
                wire,
                hello_sent,
                was_connected,
            } => {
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
                    let mut unsent: Option<bool> = None;
                    let mut buf = Vec::new();
                    {
                        profiling::profile_scope!("collab::net::recv");
                        wire.recv(&mut buf);
                    }
                    for bytes in &buf {
                        busy = true;
                        counters.bytes_in.fetch_add(bytes.len() as u64, Relaxed);
                        // A digest compares the whole scene: not while something moves.
                        if bytes.len() > 2 && bytes[1] == 17 {
                            // Also not while an edit of ours is still waiting to be shared (the
                            // 120 ms the watcher lets a typed name settle): a digest from a host
                            // that has not seen it yet would resync it away.
                            let unsent = *unsent.get_or_insert_with(|| {
                                let mut w = self.watch.lock();
                                self.scene.with_world(|world| w.collect(world, now_us));
                                !w.dirty.is_empty() || !w.removed.is_empty()
                            });
                            if quiet || unsent {
                                continue;
                            }
                        }
                        profiling::profile_scope!("collab::net::decode");
                        client.recv(bytes, now);
                    }
                    client.tick(now);
                    if now_us >= self.next_ping_us && client.is_connected() {
                        self.next_ping_us = now_us + PING_EVERY_US;
                        client.ping(now_us);
                    }
                    for (lane, bytes) in client.poll(now) {
                        counters.bytes_out.fetch_add(bytes.len() as u64, Relaxed);
                        wire.send(lane, &bytes);
                    }
                }
                for e in client.take_events() {
                    busy = true;
                    match e {
                        ClientEvent::Connected { participant, .. } => {
                            self.participant = Some(participant);
                            flags.connected = Some(true);
                            changed_snapshot = true;
                        }
                        ClientEvent::Disconnected => {
                            flags.connected = Some(false);
                            changed_snapshot = true;
                        }
                        ClientEvent::Pong(t) => {
                            counters.rtt_us.store(now_us.saturating_sub(t), Relaxed)
                        }
                        ClientEvent::Doc(_, d) => match d {
                            DocEvent::Applied { .. } => {
                                flags.moves = true;
                                counters.ops_in.fetch_add(1, Relaxed);
                            }
                            DocEvent::Resynced { .. } | DocEvent::Live => {
                                flags.structural = true;
                                changed_snapshot = true;
                            }
                            DocEvent::Rejected { reject, .. } => {
                                flags.rejected.push(reject);
                                flags.structural = true;
                                changed_snapshot = true;
                            }
                            DocEvent::Superseded { .. } => flags.structural = true,
                            DocEvent::Desync => flags.resynced = true,
                            DocEvent::Confirmed { .. } => changed_snapshot = true,
                            DocEvent::Pose { from, data, .. } => pose_in.push((from, data)),
                            _ => {}
                        },
                        ClientEvent::Refused { reason, detail } => {
                            tracing::warn!("shared session refused: {reason:?} ({detail})");
                            flags.error = Some(format!("refused: {reason:?} ({detail})"));
                        }
                        ClientEvent::ProtocolError(e) => {
                            tracing::warn!("shared session protocol error: {e:?}");
                            flags.error = Some(format!("protocol error: {e:?}"));
                        }
                        ClientEvent::DocUnavailable(d) => {
                            flags.error = Some(format!("the host has no document {d:?}"))
                        }
                        _ => {}
                    }
                }
                let now_connected = client.is_connected();
                if *was_connected && !now_connected && flags.connected.is_none() {
                    flags.connected = Some(false);
                    changed_snapshot = true;
                }
                *was_connected = now_connected;
            }
        }
        {
            let mut p = self.poses.lock();
            if std::mem::take(&mut p.structural_applied) {
                flags.structural = true;
            }
        }
        if let Some(p) = self.participant {
            if !self.namespace_set {
                let prefix = engine_collaboration::mint_id(p, 0).replace("-0", "-");
                let owner = self.namespace_owner;
                self.scene
                    .with_world(|w| pulsar_scene_model::set_id_namespace(w, owner, &prefix));
                self.namespace_set = true;
            }
        }
        if !pose_in.is_empty() {
            busy = true;
            self.receive_poses(pose_in, now_us);
        }
        // Presence: compared when something arrived, and now and then.
        if busy || now_us >= self.presence_checked + PRESENCE_CHECK_US {
            self.presence_checked = now_us;
            let sig = self.presence_signature();
            if sig != self.seen_presence {
                flags.selections = sig.0 != self.seen_presence.0;
                flags.carets = sig.1 != self.seen_presence.1;
                flags.views = sig.2 != self.seen_presence.2;
                if flags.selections {
                    self.marks_due = true;
                }
                self.seen_presence = sig;
                changed_snapshot = true;
            }
        }
        if flags.connected == Some(true) {
            self.error = None;
        }
        if let Some(e) = &flags.error {
            self.error = Some(e.clone());
            changed_snapshot = true;
        }
        if changed_snapshot {
            self.snap_dirty = true;
        }
        if !flags.is_empty() {
            let mut out = self.shared.out.lock();
            out.structural |= flags.structural;
            out.moves |= flags.moves;
            out.selections |= flags.selections;
            out.carets |= flags.carets;
            out.views |= flags.views;
            out.resynced |= flags.resynced;
            out.rejected.extend(flags.rejected);
            if flags.connected.is_some() {
                out.connected = flags.connected;
            }
            if flags.error.is_some() {
                out.error = flags.error;
            }
        }
        busy
    }

    fn presences(&self) -> Vec<(u32, Presence)> {
        match &self.side {
            Side::Guest { client, .. } => client
                .doc::<SceneDoc>(&self.id)
                .map(|r| r.presences().map(|(p, pr)| (p, pr.clone())).collect())
                .unwrap_or_default(),
            Side::Host { host, .. } => host
                .presences(&self.id)
                .into_iter()
                .map(|(p, pr)| (p, pr.clone()))
                .collect(),
        }
    }

    fn presence_signature(&self) -> (u64, u64, u64) {
        use std::hash::{Hash, Hasher};
        let mut sel_h = std::collections::hash_map::DefaultHasher::new();
        let mut view_h = std::collections::hash_map::DefaultHasher::new();
        let mut caret_h = std::collections::hash_map::DefaultHasher::new();
        for (p, pr) in self.presences() {
            (p, pr.color, pr.selection.len()).hash(&mut sel_h);
            for o in &pr.selection {
                o.hash(&mut sel_h);
            }
            if let (Some(at), Some(look)) = (pr.pointer, pr.look) {
                // Whole centimetres and degrees: a camera that hardly moved is not news.
                (
                    p,
                    (at[0] * 100.0) as i32,
                    (at[1] * 100.0) as i32,
                    (at[2] * 100.0) as i32,
                    (look[0] * 57.3) as i32,
                    (look[1] * 57.3) as i32,
                )
                    .hash(&mut view_h);
            }
            if let (Some(f), Some(c)) = (pr.focus, pr.caret) {
                (p, pr.color, (f.field, c.1)).hash(&mut caret_h);
            }
        }
        (sel_h.finish(), caret_h.finish(), view_h.finish())
    }

    // ---- presence ------------------------------------------------------------

    fn flush_presence(&mut self, now_us: u64) {
        {
            let l = self.shared.local.lock();
            if l.generation != self.local_gen {
                self.local_gen = l.generation;
                self.my_view = l.view;
                self.my_selection = l.selection.clone();
                self.my_caret = l.caret.clone();
                self.presence_dirty = true;
            }
        }
        if !self.presence_dirty {
            return;
        }
        let presence = Presence {
            color: self
                .color
                .unwrap_or_else(|| color_of(self.participant.unwrap_or(0))),
            pointer: self.my_view.map(|v| v.0),
            look: self.my_view.map(|v| v.1),
            focus: self
                .my_caret
                .as_ref()
                .map(|(o, f, _)| collab::ids::FieldKey {
                    obj: engine_collaboration::selection_key(o),
                    field: field_id(f),
                }),
            caret: self
                .my_caret
                .as_ref()
                .map(|(_, _, at)| (*at as u32, *at as u32)),
            selection: self
                .my_selection
                .iter()
                .map(|i| engine_collaboration::selection_key(i))
                .collect(),
            active: true,
            name: self.name.clone(),
        };
        let id = self.id.clone();
        match &mut self.side {
            Side::Guest { client, .. } => {
                if let Some(r) = client.doc_mut::<SceneDoc>(&id) {
                    // The replica paces each channel itself.
                    r.set_presence(presence);
                }
                self.presence_dirty = false;
            }
            Side::Host { host, wire, .. } => {
                if self.host_presence_at == 0 || now_us >= self.host_presence_at + 16_000 {
                    self.host_presence_at = now_us.max(1);
                    let outs = host.set_local_presence(&id, &presence);
                    send_all(wire.as_mut(), &self.shared, outs);
                    self.presence_dirty = false;
                }
            }
        }
    }

    // ---- local detection -------------------------------------------------------

    /// What was changed in the world that no recorded edit covers: transforms
    /// stream, everything else becomes an op once it has been quiet a moment.
    fn detect_local(&mut self, now: u64, now_us: u64) -> bool {
        profiling::profile_scope!("collab::net::detect");
        if !self.is_live() {
            return false;
        }
        let scene = self.scene.clone();
        if self.refuses_edits() {
            // Read and forgotten, so that none of it is sent later either.
            let mut w = self.watch.lock();
            scene.with_world(|world| w.collect(world, now_us));
            w.dirty.clear();
            w.removed.clear();
            self.streaming.clear();
            return false;
        }
        let mut ready: Vec<(String, Dirty, bool)> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        {
            let mut w = self.watch.lock();
            scene.with_world(|world| w.collect(world, now_us));
            if w.overflows > self.shared.counters.journal_overflows.load(Relaxed) {
                self.shared
                    .counters
                    .journal_overflows
                    .store(w.overflows, Relaxed);
                // Too much changed to follow: the host's digest repairs the others.
                if matches!(self.side, Side::Host { .. }) {
                    self.digest_due = Some(now_us + 1_000_000);
                }
            }
            removed.append(&mut w.removed);
            let mut take = Vec::new();
            for (id, d) in w.dirty.iter_mut() {
                if d.transform {
                    d.transform = false;
                    let s = self.streaming.entry(id.clone()).or_insert(Streaming {
                        changed: false,
                        last_change_us: now_us,
                    });
                    s.changed = true;
                    s.last_change_us = d.last_us.max(s.last_change_us);
                }
                let quiet_for = if d.created {
                    EDIT_QUIET_US / 2
                } else {
                    EDIT_QUIET_US
                };
                if d.other() && now_us >= d.last_us + quiet_for {
                    take.push(id.clone());
                }
            }
            for id in take {
                if let Some(d) = w.dirty.remove(&id) {
                    ready.push((id, d, false));
                }
            }
            w.dirty.retain(|_, d| d.other());
        }
        // Transforms that stopped changing without a recorded edit are committed.
        let committed: Vec<String> = self
            .streaming
            .iter()
            .filter(|(_, s)| !s.changed && now_us >= s.last_change_us + COMMIT_QUIET_US)
            .map(|(id, _)| id.clone())
            .collect();
        for id in committed {
            self.streaming.remove(&id);
            match ready.iter_mut().find(|(i, _, _)| *i == id) {
                Some(r) => r.2 = true,
                None => ready.push((id, Dirty::default(), true)),
            }
        }
        if ready.is_empty() && removed.is_empty() {
            return false;
        }
        profiling::profile_scope!("collab::net::apply");
        let mut edits: Vec<Edit> = removed.into_iter().map(|id| Edit::Remove { id }).collect();
        let tags = tags();
        scene.with_world(|world| {
            let mut watch = self.watch.lock();
            // Parents before children.
            ready.sort_by_key(|(id, _, _)| depth_of(world, id));
            for (id, d, with_transform) in &ready {
                edits_for(
                    world,
                    id,
                    d,
                    *with_transform,
                    &mut edits,
                    &tags,
                    &mut watch.data,
                );
            }
        });
        // Sibling moves last, each after the move it follows.
        let edits = engine_collaboration::diff::order_moves(edits);
        // A value the wire cannot carry is not shared by the log (the host's digest repairs
        // the others; a guest's own edit stays local) and is said so, not dropped silently.
        let (edits, too_big) = split_oversize(edits);
        if let Some(why) = too_big {
            tracing::warn!("a local edit is too large to share: {why}");
            self.out(|o| o.error = Some(format!("an edit was too large to share: {why}")));
        }
        // One op carries up to 200 edits: a whole selection that came to rest is one op.
        for op in edits.chunks(200).map(|c| SceneOp(c.to_vec())) {
            self.shared.counters.detected_edits.fetch_add(1, Relaxed);
            self.submit_detected(op, now);
        }
        true
    }

    /// Share an edit that is already in the world: checked and ordered like
    /// any other, not an undo step.
    fn submit_detected(&mut self, op: SceneOp, now: u64) {
        let id = self.id.clone();
        match &mut self.side {
            Side::Host { host, wire, .. } => {
                match host.submit_local_applied::<SceneDoc>(&id, op, now) {
                    Ok((outs, _)) => {
                        self.shared.counters.ops_out.fetch_add(1, Relaxed);
                        send_all(wire.as_mut(), &self.shared, outs);
                    }
                    Err(r) => tracing::debug!("a detected edit was not taken: {r:?}"),
                }
            }
            Side::Guest { client, .. } => {
                if let Some(rep) = client.doc_mut::<SceneDoc>(&id) {
                    self.shared.counters.ops_out.fetch_add(1, Relaxed);
                    if let Err(e) = rep.local_applied_streaming(op, SceneUndo::none(), now) {
                        tracing::debug!("a detected edit was not taken: {e:?}");
                    }
                }
            }
        }
    }

    // ---- poses ---------------------------------------------------------------

    fn peer_ids(&self) -> Vec<u32> {
        match &self.side {
            Side::Guest { .. } => vec![0],
            Side::Host { host, .. } => host
                .participants()
                .into_iter()
                .filter(|(_, _, _, up)| *up)
                .map(|(p, ..)| p)
                .collect(),
        }
    }

    fn send_poses(&mut self, now: u64, now_us: u64) -> bool {
        if !self.is_live() {
            return false;
        }
        let mut busy = false;
        // Sample what is being dragged, at the stream's own rate.
        if now_us >= self.next_pose_us {
            let changed: Vec<String> = self
                .streaming
                .iter_mut()
                .filter(|(_, s)| s.changed)
                .take(MAX_STREAMING)
                .map(|(id, s)| {
                    s.changed = false;
                    id.clone()
                })
                .collect();
            if !changed.is_empty() {
                self.next_pose_us = now_us + POSE_GAP_US;
                let mut samples: Vec<(String, [f64; 9])> = Vec::with_capacity(changed.len());
                self.scene.with_world(|w| {
                    for id in &changed {
                        if let Some(t) = w.entity_for(id).and_then(|e| w.get::<Transform>(e)) {
                            samples.push((id.clone(), lanes_of(&t.load())));
                        }
                    }
                });
                for p in self.peer_ids() {
                    let ep = self
                        .eps
                        .entry(p)
                        .or_insert_with(|| Endpoint::new(Schema::transform()));
                    for (id, l) in &samples {
                        ep.tx.set(id, l);
                    }
                }
            }
        }
        // Send what each peer is owed.
        let peers: Vec<u32> = self.eps.keys().copied().collect();
        let id = self.id.clone();
        for p in peers {
            for _ in 0..POSE_FRAMES_PER_STEP {
                let Some(ep) = self.eps.get_mut(&p) else {
                    break;
                };
                if !ep.due(now_us) {
                    break;
                }
                let mut frame = std::mem::take(&mut self.frame);
                let built = {
                    profiling::profile_scope!("collab::net::encode");
                    ep.build(now_us, POSE_FRAME_BYTES, &mut frame, |_| true)
                };
                if !built {
                    self.frame = frame;
                    break;
                }
                busy = true;
                let c = &self.shared.counters;
                c.pose_frames_out.fetch_add(1, Relaxed);
                c.pose_bytes_out.fetch_add(frame.len() as u64, Relaxed);
                c.bytes_out.fetch_add(frame.len() as u64, Relaxed);
                profiling::profile_scope!("collab::net::send");
                match &mut self.side {
                    Side::Guest { client, wire, .. } => {
                        if let Some(r) = client.doc_mut::<SceneDoc>(&id) {
                            r.send_pose(now_us, frame.clone());
                        }
                        // The replica queued it; flush it now, not at the next poll.
                        for (lane, bytes) in client.poll(now) {
                            wire.send(lane, &bytes);
                        }
                    }
                    Side::Host { host, wire, .. } => {
                        let outs = host.send_pose_to(&id, p, now_us, frame.clone());
                        send_all(wire.as_mut(), &self.shared, outs);
                    }
                }
                self.frame = frame;
            }
        }
        busy
    }

    /// Frames from `from` (a guest, or the host as 0): their states go to the
    /// interpolation, and the host passes them on to the other guests.
    fn receive_poses(&mut self, frames: Vec<(u32, Vec<u8>)>, now_us: u64) {
        profiling::profile_scope!("collab::net::decode_pose");
        let is_host = matches!(self.side, Side::Host { .. });
        for (from, data) in frames {
            let c = &self.shared.counters;
            c.pose_frames_in.fetch_add(1, Relaxed);
            let mut got: Vec<(String, u64, [f64; 9])> = Vec::new();
            let ep = self
                .eps
                .entry(from)
                .or_insert_with(|| Endpoint::new(Schema::transform()));
            let r = ep.receive(&data, now_us, |k, t, v| {
                let mut l = [0.0; 9];
                l.copy_from_slice(&v[..9]);
                got.push((k.clone(), t, l));
            });
            if r.is_err() {
                c.lossy_dropped.fetch_add(1, Relaxed);
                continue;
            }
            c.pose_samples_in.fetch_add(got.len() as u64, Relaxed);
            let others: Vec<u32> = if is_host {
                self.peer_ids().into_iter().filter(|p| *p != from).collect()
            } else {
                Vec::new()
            };
            let mut p = self.poses.lock();
            for (k, t, l) in got {
                // What this editor is dragging itself is not moved by anyone else's samples.
                if self.streaming.contains_key(&k) {
                    continue;
                }
                p.interp.push(&k, t, &l);
                for o in &others {
                    let ep = self
                        .eps
                        .entry(*o)
                        .or_insert_with(|| Endpoint::new(Schema::transform()));
                    ep.tx.set(&k, &l);
                }
            }
        }
    }

    fn interpolate(&mut self, now_us: u64) -> bool {
        let mut writes: Vec<(String, TransformValue, bool)> = Vec::new();
        {
            let mut p = self.poses.lock();
            if p.interp.active() == 0 {
                self.shared.counters.interp_active.store(0, Relaxed);
                return false;
            }
            if now_us < self.next_interp_us {
                // Still moving, but not due: nothing is consumed.
                return true;
            }
            self.next_interp_us = now_us + INTERP_GAP_US;
            p.interp.evaluate(now_us, |k, v, settled| {
                writes.push((k.clone(), transform_of(v), settled))
            });
            self.shared
                .counters
                .interp_active
                .store(p.interp.active() as u64, Relaxed);
        }
        if writes.is_empty() {
            return false;
        }
        profiling::profile_scope!("collab::net::interp");
        let poses = Arc::clone(&self.poses);
        let watch = Arc::clone(&self.watch);
        let streaming: Vec<String> = self.streaming.keys().cloned().collect();
        // Shared writes: a read lock, so a frame in progress does not stop them.
        let done = self.scene.try_with_world(LOCK_WAIT, |w| {
            let mut watch = watch.lock();
            let now = watch.now_us;
            watch.collect(w, now);
            let mut p = poses.lock();
            let mut moves = Vec::with_capacity(writes.len());
            let mut moved_ids = Vec::with_capacity(writes.len());
            for (id, t, settled) in &writes {
                if streaming.contains(id) {
                    p.interp.forget(id);
                    continue;
                }
                let Some(e) = w.entity_for(id) else {
                    p.interp.forget(id);
                    continue;
                };
                let cur = w.get::<Transform>(e).map(|t| t.load());
                if let (Some(cur), Some(shown)) = (cur, p.shown.get(id)) {
                    if cur != *shown {
                        // Someone else (the local user) moved it: theirs wins.
                        p.interp.forget(id);
                        p.shown.remove(id);
                        continue;
                    }
                }
                // What the world will hold: what an edit may store.
                let mut t = *t;
                match objects::validate_transform_fields(
                    Some(t.position),
                    Some(t.rotation),
                    Some(t.scale),
                ) {
                    Ok(scale) => t.scale = scale.unwrap_or(t.scale),
                    Err(reason) => {
                        tracing::error!(object = %id, "rejected transform: {reason}");
                        continue;
                    }
                }
                if cur.is_some() && cur != Some(t) {
                    watch.expect_echo(e, t);
                    moves.push((e, t));
                    moved_ids.push(id.as_str());
                }
                if *settled {
                    p.shown.remove(id);
                } else {
                    p.shown.insert(id.clone(), t);
                }
            }
            // One commit: a frame shows all of a remote group move or none of it.
            write_transforms(w, &moves);
            for id in &moved_ids {
                let children = crate::scene_edit::classes::relayout_children(w, id);
                let moved = objects::Moved {
                    written: None,
                    children,
                };
                watch.expect_moved(w, &moved);
            }
            moves.len() as u64
        });
        match done {
            Some(n) => {
                self.shared.counters.interp_writes.fetch_add(n, Relaxed);
                if n > 0 {
                    self.shared.out.lock().moves = true;
                }
                true
            }
            None => {
                // Something holds the scene exclusively: those samples were consumed, the
                // next evaluation carries newer ones (a lossy lane never waits).
                self.shared.counters.lock_skips.fetch_add(1, Relaxed);
                false
            }
        }
    }

    // ---- remote selection marks --------------------------------------------------

    fn marks(&mut self) {
        if !self.marks_due {
            return;
        }
        profiling::profile_scope!("collab::net::marks");
        use pulsar_scene_model::RemoteSelected;
        let selections: Vec<(u32, u32, Vec<collab::ids::ObjectId>)> = self
            .presences()
            .into_iter()
            .map(|(p, pr)| (p, pr.color, pr.selection))
            .collect();
        let any = selections.iter().any(|(_, _, o)| !o.is_empty());
        // Which marks change: worked out under the read lock, since it walks
        // every object. The write lock is taken only if there is something to
        // write, and only for those rows.
        let changes = |world: &World| {
            let revision = world.revision();
            let mut wanted: HashMap<pulsar_scenedb::Entity, u32> = HashMap::new();
            if any {
                let keys: Vec<(pulsar_scenedb::Entity, collab::ids::ObjectId)> = world
                    .query::<&pulsar_scene_model::StableId>()
                    .map(|(e, id)| (e, engine_collaboration::selection_key(&id.0)))
                    .collect();
                for (_, color, objects) in &selections {
                    for (entity, key) in &keys {
                        if objects.contains(key) {
                            wanted.insert(*entity, *color);
                        }
                    }
                }
            }
            let shown: HashMap<pulsar_scenedb::Entity, u32> = world
                .query::<&RemoteSelected>()
                .map(|(e, r)| (e, r.color))
                .collect();
            let removed: Vec<pulsar_scenedb::Entity> = shown
                .keys()
                .copied()
                .filter(|e| !wanted.contains_key(e))
                .collect();
            wanted.retain(|entity, color| shown.get(entity) != Some(color));
            (revision, removed, wanted)
        };
        let done = match self.scene.try_with_world(LOCK_WAIT, changes) {
            Some((_, removed, set)) if removed.is_empty() && set.is_empty() => Some(()),
            Some((revision, mut removed, mut set)) => {
                let watch = Arc::clone(&self.watch);
                self.scene.try_with_world_mut(LOCK_WAIT, |world| {
                    // Something was written in between: compare again here.
                    if revision == 0 || world.revision() != revision {
                        (_, removed, set) = changes(world);
                    }
                    let mut watch = watch.lock();
                    let now = watch.now_us;
                    watch.collect(world, now);
                    for entity in removed {
                        world.remove::<RemoteSelected>(entity);
                    }
                    for (entity, color) in set {
                        world.insert(entity, RemoteSelected { color });
                    }
                    watch.discard(world);
                })
            }
            None => None,
        };
        if done.is_some() {
            self.marks_due = false;
        } else {
            self.shared.counters.lock_skips.fetch_add(1, Relaxed);
        }
    }

    // ---- what the UI reads ------------------------------------------------------------

    fn publish(&mut self, now_us: u64) {
        if !self.snap_dirty && now_us < self.snap_at + 250_000 {
            return;
        }
        self.snap_dirty = false;
        self.snap_at = now_us;
        profiling::profile_scope!("collab::net::publish");
        let mut people = Vec::new();
        let presences = self.presences();
        let (host, connected, can_undo, can_redo) = match &self.side {
            Side::Host {
                host, undo, redo, ..
            } => {
                people.push((
                    0,
                    "Host (you)".to_string(),
                    true,
                    self.color.unwrap_or_else(|| color_of(0)),
                ));
                for (p, n, _, up) in host.participants() {
                    let color = presences
                        .iter()
                        .find(|(who, _)| *who == p)
                        .map_or_else(|| color_of(p), |(_, pr)| pr.color);
                    people.push((p, n, up, color));
                }
                (true, true, !undo.is_empty(), !redo.is_empty())
            }
            Side::Guest { client, .. } => {
                let r = client.doc::<SceneDoc>(&self.id);
                if let Some(me) = self.participant {
                    people.push((
                        me,
                        "You".to_string(),
                        client.is_connected(),
                        self.color.unwrap_or_else(|| color_of(me)),
                    ));
                }
                for (p, pr) in &presences {
                    let name = match pr.name.as_str() {
                        "" if *p == 0 => "Host".to_string(),
                        "" => format!("Editor {p}"),
                        name => name.to_string(),
                    };
                    people.push((*p, name, true, pr.color));
                }
                (
                    false,
                    client.is_connected(),
                    r.is_some_and(|r| r.can_undo()),
                    r.is_some_and(|r| r.can_redo()),
                )
            }
        };
        let snap = Snapshot {
            host,
            live: self.is_live(),
            connected,
            participant: self.participant,
            people,
            presences,
            can_undo,
            can_redo,
            error: self.error.clone(),
            debug: self.debug_state(),
        };
        *self.shared.snap.lock() = Arc::new(snap);
    }

    pub(super) fn debug_state(&self) -> String {
        match &self.side {
            // No `doc_state` here: it hashes the whole scene, and this runs every publish.
            Side::Host { host, conns, .. } => format!(
                "host: conns {conns:?}, term {}, participants {:?}",
                host.term(),
                host.participants()
            ),
            Side::Guest {
                client, hello_sent, ..
            } => {
                let r = client.doc::<SceneDoc>(&self.id);
                format!(
                    "guest: hello_sent {hello_sent}, connected {}, participant {:?}, replica {:?}",
                    client.is_connected(),
                    client.participant(),
                    r.map(|r| (
                        r.is_live(),
                        r.is_syncing(),
                        r.applied_seq(),
                        r.pending_len(),
                        r.stats()
                    ))
                )
            }
        }
    }

    /// Have the host broadcast its digest at the next step (tests).
    #[cfg(test)]
    pub(super) fn force_digest(&mut self) {
        self.digest_due = Some(0);
        self.quiet_until_us = 0;
    }

    /// Objects being streamed or interpolated right now (tests, status).
    pub(super) fn moving(&self) -> usize {
        self.streaming.len() + self.poses.lock().interp.active()
    }
}

fn depth_of(world: &World, id: &str) -> usize {
    let mut d = 0;
    let mut cur = world.entity_for(id).and_then(|e| world.parent_of(e));
    while let Some(p) = cur {
        d += 1;
        if d > 1000 {
            break;
        }
        cur = world.parent_of(p);
    }
    d
}

fn send_all(wire: &mut dyn HostWire, shared: &Shared, outs: Vec<Out>) {
    for o in outs {
        shared
            .counters
            .bytes_out
            .fetch_add(o.bytes.len() as u64, Relaxed);
        wire.send(o.conn, o.lane, &o.bytes);
    }
}

/// The ops that share what changed about `id` (already in the world).
/// `edits` without the ones whose value is over the wire bound, and why the first was left out.
fn split_oversize(edits: Vec<Edit>) -> (Vec<Edit>, Option<String>) {
    let mut why = None;
    let kept = edits
        .into_iter()
        .filter(
            |e| match engine_collaboration::diff::unsendable(std::slice::from_ref(e)) {
                Some(w) => {
                    why.get_or_insert(w);
                    false
                }
                None => true,
            },
        )
        .collect();
    (kept, why)
}

fn edits_for(
    world: &World,
    id: &str,
    d: &Dirty,
    with_transform: bool,
    edits: &mut Vec<Edit>,
    tags: &engine_collaboration::Tags,
    cache: &mut super::watch::DataCache,
) {
    let Some(node) = node_of(world, id) else {
        return;
    };
    if d.created {
        edits.push(Edit::Create {
            id: id.to_string(),
            node: node.to_string(),
        });
        return;
    }
    let set = |path: &str, v: &Value| Edit::Set {
        id: id.to_string(),
        path: path.to_string(),
        value: v.to_string(),
    };
    if d.name {
        edits.push(set("name", &node["name"]));
    }
    if d.visibility {
        edits.push(set("visible", &node["visible"]));
        edits.push(set("locked", &node["locked"]));
    }
    if d.props {
        edits.push(set("props", &node["props"]));
    }
    if d.parent {
        edits.push(Edit::Reparent {
            id: id.to_string(),
            parent: node["parent"].as_str().map(str::to_string),
        });
    } else if d.order {
        // Moved among its siblings (a reparent already appends it last).
        let sibs = crate::scene_edit::collab::siblings_of(world, id);
        if let Some(p) = sibs.iter().position(|s| s == id) {
            edits.push(Edit::MoveSibling {
                id: id.to_string(),
                after: p.checked_sub(1).map(|q| sibs[q].clone()),
            });
        }
    }
    if with_transform {
        edits.push(set("transform", &node["transform"]));
    }
    let comps: &[Value] = node["components"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let iid = |c: &Value| c["data"]["__instance_id"].as_str().map(str::to_string);
    for (i, c) in comps.iter().enumerate() {
        let Some(this) = iid(c) else { continue };
        if d.added.contains(&this) {
            let after = if i == 0 { None } else { iid(&comps[i - 1]) };
            edits.push(Edit::AddComponent {
                id: id.to_string(),
                after,
                component: c.to_string(),
            });
        } else if d.data.contains(&this) {
            let mut data = c["data"].clone();
            if let Some(m) = data.as_object_mut() {
                m.remove(engine_collaboration::path::INSTANCE_ID);
            }
            engine_collaboration::diff::data_edits(
                id,
                &format!("components/{this}/data"),
                cache.get(id, &this),
                &data,
                tags,
                edits,
            );
            cache.put(id, &this, data);
        }
    }
    for gone in &d.removed {
        edits.push(Edit::RemoveComponent {
            id: id.to_string(),
            instance: gone.clone(),
        });
    }
}
