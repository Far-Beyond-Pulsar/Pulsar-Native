//! The editor's `construct` pump: a [`SessionKind::Editor`] session over the
//! editor's own scene. It also runs the systems that show there what a game
//! begins with (`System::while_editing`).
//!
//! # Where it runs, and why there
//!
//! The pump runs once per viewport frame in `SceneRenderer::upload`. That is
//! the one place every frame's writes (a gizmo drag, an inspector slider,
//! undo) have landed and that runs once per frame whatever the number of
//! writes. The pump reads its own change-journal cursors
//! (`docs/public/docs/engine-dev/scene-data/scene-data.md`, "Observers").
//!
//! # World ownership (doc 2.4)
//!
//! A Play-in-Editor game runs on this same world, with a session of its own
//! that delivers `construct` itself. While it does, this pump is
//! **suspended** ([`EditorConstructPump::suspend_for_play`]); on Stop the
//! editor restores its snapshot and calls
//! [`EditorConstructPump::resume_after_play`], which resumes with one
//! rescan: every live instance constructs once, however many components the
//! restore touched.

use super::SharedScene;
use crate::scene::lock::SceneLockExt as _;
use parking_lot::Mutex;
use pulsar_events::EventHub;
use pulsar_scenedb::Entity;
use pulsar_world_registry::{ConstructStats, Session, SessionKind};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a frame is to a system: a viewport may have rested for hours.
const LONGEST_FRAME: Duration = Duration::from_millis(100);

struct Inner {
    session: Session,
    events: EventHub,
    /// The world revision after the last pump, so an idle frame (nothing
    /// written, including by this pump's own `construct`s) costs a read
    /// lock and no more.
    last_revision: Option<u64>,
    /// Where the view was then, and when that was.
    last_view: [f64; 3],
    last_ran: Instant,
}

/// A handle to the editor's construct pump. Clones share one session.
#[derive(Clone)]
pub struct EditorConstructPump(Arc<Mutex<Inner>>);

impl Default for EditorConstructPump {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorConstructPump {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Inner {
            session: Session::new(SessionKind::Editor),
            events: EventHub::new(),
            last_revision: None,
            last_view: [0.0; 3],
            last_ran: Instant::now(),
        })))
    }

    /// Deliver the `construct`s of what was written to `scene` since the last
    /// pump. Returns how many ran. The systems that run while editing follow,
    /// also when the view alone moved or one of them waits. Cheap when nothing
    /// changed.
    pub fn pump(&self, scene: &SharedScene) -> usize {
        let mut inner = self.0.lock();
        if inner.session.construct_suspended() {
            return 0;
        }
        let (is_written, view, waits) = {
            let world = &scene.read_traced().world;
            (
                inner.last_revision != Some(world.revision()) || inner.session.rescan_pending(),
                world.asset_focus(),
                pulsar_world_registry::waits_while_editing(world),
            )
        };
        let now = Instant::now();
        let went = now.duration_since(std::mem::replace(&mut inner.last_ran, now));
        let moved = std::mem::replace(&mut inner.last_view, view) != view;
        // Time that was asked to run runs on every frame that is drawn.
        let previews = inner
            .session
            .scope()
            .resource::<pulsar_world_registry::PreviewClock>()
            .is_some();
        if !(is_written || moved || waits || previews) {
            return 0;
        }
        let Inner {
            session,
            events,
            last_revision,
            ..
        } = &mut *inner;
        let mut store = scene.write_traced();
        let delivered = if is_written {
            pulsar_world_registry::pump_construct(&mut store.world, events, session)
        } else {
            0
        };
        let seconds = went.min(LONGEST_FRAME).as_secs_f32();
        pulsar_world_registry::step_while_editing(&mut store.world, events, seconds, session);
        // After the pump: its own constructs' and systems' writes are not new work.
        *last_revision = Some(store.world.revision());
        delivered
    }

    /// Lets the level's time run `speed` times as fast as real time while it
    /// is edited, or stops it. It runs with the frames that are drawn, so not
    /// while no viewport shows the level.
    pub fn set_preview(&self, speed: Option<f32>) {
        let mut inner = self.0.lock();
        let scope = inner.session.scope_mut();
        match speed {
            Some(speed) => {
                scope.insert_resource(pulsar_world_registry::PreviewClock { speed });
            }
            None => {
                scope.remove_resource::<pulsar_world_registry::PreviewClock>();
                // The systems put back what they changed.
                inner.last_revision = None;
            }
        }
    }

    /// A play session now owns the world: deliver nothing until
    /// [`Self::resume_after_play`].
    pub fn suspend_for_play(&self) {
        self.0.lock().session.set_construct_suspended(true);
    }

    /// The play session ended and the editor restored its world: resume,
    /// with one rescan.
    pub fn resume_after_play(&self) {
        self.0.lock().session.set_construct_suspended(false);
    }

    /// The scene's content was replaced wholesale (a snapshot restore, a
    /// level load): scan once instead of reading each change.
    pub fn request_rescan(&self) {
        self.0.lock().session.request_rescan();
    }

    /// An editor write that knows which property it changed says so; the
    /// instance's `construct` carries the name.
    pub fn note_changed(&self, instance: Entity, property: impl Into<String>) {
        self.0.lock().session.note_changed(instance, property);
    }

    /// Whether the pump is suspended (a play session owns the world).
    pub fn is_suspended(&self) -> bool {
        self.0.lock().session.construct_suspended()
    }

    /// What the pump did so far.
    pub fn stats(&self) -> ConstructStats {
        self.0.lock().session.construct_stats()
    }

    /// The editor session's kind: always [`SessionKind::Editor`].
    pub fn kind(&self) -> SessionKind {
        self.0.lock().session.kind()
    }

    /// Run `f` on the editor session (resources a plugin keeps for the
    /// editor, tests).
    pub fn with_session<R>(&self, f: impl FnOnce(&mut Session) -> R) -> R {
        f(&mut self.0.lock().session)
    }
}
