//! The level editor's part of the project session: a level that is open in a
//! session is shared without anyone asking for it.
//!
//! [`drive`] runs on the panel's drain loop. It keeps the level session in step
//! with what is open and with what the project session says: which level,
//! whether the copy is synced, who holds the level. Opening another level,
//! losing the connection and the holder leaving are all the same thing to it,
//! a session that no longer matches.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use collab::host::ConnId;
use collab::Lane;
use project_session::{LevelLease, LevelPort, LevelRole, Session};

use super::{ClientWire, HostWire, LevelCollab};
use crate::state::LevelEditorState;

/// The token a level session asks for: the project session has already
/// authenticated everyone who can reach it.
const LEVEL_TOKEN: &str = "project-session";

/// Size and time of a level file as it was last loaded.
type Stamp = (u64, Option<u128>);

/// A level file's stamp, asked in an editor task ([`drive`] runs on the UI
/// thread).
#[derive(Clone)]
struct PendingStamp(Arc<OnceLock<Option<Stamp>>>);

impl PendingStamp {
    fn ask(path: Option<&Path>) -> Self {
        let answer = Arc::new(OnceLock::new());
        let Some(path) = path.map(Path::to_path_buf) else {
            let _ = answer.set(None);
            return Self(answer);
        };
        let slot = answer.clone();
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Check the level file",
                "levels",
                editor_task_queue::TaskDuration::Short,
            ),
            move |_| {
                let stamp = engine_fs::virtual_fs::metadata(&path)
                    .ok()
                    .map(|m| (m.size, m.modified_ns));
                let _ = slot.set(stamp);
                Ok::<(), String>(())
            },
        );
        Self(answer)
    }

    /// `None` until the task answered.
    fn get(&self) -> Option<Option<Stamp>> {
        self.0.get().copied()
    }
}

/// What the editor keeps for the shared level.
#[derive(Default)]
pub struct SharedLevel {
    lease: Option<LevelLease>,
    /// The level session running for this generation of the lease.
    running: Option<u32>,
    /// A generation that could not be started; not tried again.
    failed: Option<u32>,
    /// The open level's file and what it held when this editor read it.
    loaded: Option<(PathBuf, PendingStamp)>,
    /// What the file holds now, being asked for a generation of the lease
    /// this editor is about to hold.
    on_disk: Option<(u32, PendingStamp)>,
    /// The colour the running level session shows us in.
    color: u32,
}

/// A copy of the scene (a tool query's) holds no level.
impl Clone for SharedLevel {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl SharedLevel {
    fn release(&mut self) -> bool {
        self.lease = None;
        self.failed = None;
        self.on_disk = None;
        self.running.take().is_some()
    }
}

/// The level as the session names it: project relative, forward slashes.
pub fn level_key(root: &Path, level: &Path) -> Option<String> {
    let relative = level.strip_prefix(root).ok()?;
    let parts: Vec<_> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// What the caller has to do after [`drive`].
#[derive(Default)]
pub struct Driven {
    /// The level session started or ended.
    pub changed: bool,
    /// The file changed since it was loaded and this editor is about to hold
    /// the level for everyone: load it again first.
    pub reload: Option<PathBuf>,
}

/// Bring the level session in line with the open level and the project session.
pub fn drive(state: &mut LevelEditorState, session: Option<Arc<Session>>) -> Driven {
    let mut out = Driven::default();
    let mut shared = std::mem::take(&mut state.scene.shared_level);
    let path = state.scene.current_scene.clone();

    // Remember what the open level was read from.
    match &path {
        Some(path) if shared.loaded.as_ref().is_none_or(|(p, _)| p != path) => {
            shared.loaded = Some((path.clone(), PendingStamp::ask(Some(path))));
            shared.on_disk = None;
        }
        Some(_) => {}
        None => shared.loaded = None,
    }

    // Stopped behind our back (the level was opened again): give the level
    // up and take it anew, so the others start over too.
    if state.scene.collab.is_none() && shared.running.is_some() {
        shared.release();
    }
    let wanted = session
        .as_ref()
        .zip(path.as_ref())
        .and_then(|(s, p)| level_key(s.root(), p));
    let held = shared.lease.as_ref().is_some_and(|lease| {
        Some(lease.path()) == wanted.as_deref()
            && session
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, lease.session()))
    });
    if !held {
        if shared.release() {
            state.scene.stop_collab();
            out.changed = true;
        }
        if let (Some(session), Some(wanted)) = (&session, &wanted) {
            shared.lease = session.level_open(wanted);
        }
    }

    // Nothing is shared until the copy is synced, or while the game runs. A
    // view-only participant shares too: they see the level as it changes.
    let may_share =
        session.as_ref().is_some_and(|s| s.store().is_synced()) && state.scene.is_edit_mode();
    let role = shared
        .lease
        .as_ref()
        .filter(|_| may_share)
        .and_then(LevelLease::role);
    let color = role.as_ref().map(|r| r.color);
    if shared.running != role.as_ref().map(|r| r.generation) {
        if shared.running.take().is_some() {
            state.scene.stop_collab();
            out.changed = true;
        }
        if let Some(role) = role.filter(|r| shared.failed != Some(r.generation)) {
            // Only the holder reloads a file that changed, so only the holder
            // waits to hear what the file holds.
            let mut waiting = false;
            let mut changed_to = None;
            if role.authority == role.me && !state.scene.has_unsaved_changes {
                if !matches!(&shared.on_disk, Some((generation, _)) if *generation == role.generation)
                {
                    shared.on_disk = Some((role.generation, PendingStamp::ask(path.as_deref())));
                }
                let on_disk = shared.on_disk.as_ref().and_then(|(_, asked)| asked.get());
                let loaded = shared.loaded.as_ref().map(|(_, loaded)| loaded.get());
                match (on_disk, loaded) {
                    (Some(on_disk), Some(Some(loaded))) if on_disk != loaded => {
                        changed_to = Some(on_disk);
                    }
                    (Some(_), Some(Some(_)) | None) => {}
                    _ => waiting = true,
                }
            }
            if state.editor_loading.snapshot().is_some() || waiting {
                // A load is running (share what it produces), or the file is
                // still being looked at.
            } else if let Some(on_disk) = changed_to {
                if let Some(path) = &path {
                    let answer = Arc::new(OnceLock::from(on_disk));
                    shared.loaded = Some((path.clone(), PendingStamp(answer)));
                    shared.on_disk = None;
                    out.reload = Some(path.clone());
                }
            } else {
                shared.on_disk = None;
                let level = shared
                    .lease
                    .as_ref()
                    .map(|l| l.path().to_string())
                    .unwrap_or_default();
                match start(state, &level, &role) {
                    Ok(()) => {
                        shared.running = Some(role.generation);
                        shared.color = role.color;
                        out.changed = true;
                    }
                    Err(error) => {
                        shared.failed = Some(role.generation);
                        tracing::warn!("could not share the level: {error}");
                    }
                }
            }
        }
    }
    // A colour chosen while the level is shared.
    if let Some(color) = color.filter(|c| shared.running.is_some() && *c != shared.color) {
        if let Some(collab) = &state.scene.collab {
            shared.color = color;
            collab.lock().set_color(color);
        }
    }
    state.scene.shared_level = shared;
    out
}

fn start(state: &mut LevelEditorState, level: &str, role: &LevelRole) -> Result<(), String> {
    let mut session = if role.authority == role.me {
        let wire = PortHost::new(role.port.clone());
        LevelCollab::host(state.scene.live_scene(), level, LEVEL_TOKEN, Box::new(wire))
    } else {
        let wire = PortClient {
            port: role.port.clone(),
            authority: role.authority,
        };
        LevelCollab::join(
            state.scene.live_scene(),
            level,
            &role.name,
            LEVEL_TOKEN,
            Box::new(wire),
        )
    };
    session.set_edit_gate(state.scene.sync);
    session.set_color(role.color);
    session.set_name(&role.name);
    state.scene.start_collab(session)
}

/// A member's wire to the authority.
struct PortClient {
    port: Arc<LevelPort>,
    authority: u32,
}

impl ClientWire for PortClient {
    fn send(&mut self, lane: Lane, bytes: &[u8]) {
        self.port.send(self.authority, lane, bytes);
    }

    fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        out.extend(self.port.take_frames().into_iter().map(|(_, b)| b));
    }

    fn is_open(&self) -> bool {
        !self.port.is_closed()
    }
}

/// The authority's wire: one connection per member, made on its first frame.
/// The connection number is the participant's.
struct PortHost {
    port: Arc<LevelPort>,
    queues: HashMap<u32, Vec<Vec<u8>>>,
    fresh: Vec<ConnId>,
    gone: Vec<ConnId>,
}

impl PortHost {
    fn new(port: Arc<LevelPort>) -> Self {
        Self {
            port,
            queues: HashMap::new(),
            fresh: Vec::new(),
            gone: Vec::new(),
        }
    }

    fn pull(&mut self) {
        for who in self.port.take_left() {
            if self.queues.remove(&who).is_some() {
                self.gone.push(who.into());
            }
        }
        for (from, bytes) in self.port.take_frames() {
            if !self.queues.contains_key(&from) {
                self.fresh.push(from.into());
            }
            self.queues.entry(from).or_default().push(bytes);
        }
        if self.port.is_closed() {
            self.gone
                .extend(self.queues.drain().map(|(who, _)| ConnId::from(who)));
        }
    }
}

impl HostWire for PortHost {
    fn accept(&mut self) -> Vec<ConnId> {
        self.pull();
        std::mem::take(&mut self.fresh)
    }

    fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>) {
        self.pull();
        if let Some(queue) = u32::try_from(conn)
            .ok()
            .and_then(|who| self.queues.get_mut(&who))
        {
            out.append(queue);
        }
    }

    fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]) {
        if let Ok(who) = u32::try_from(conn) {
            self.port.send(who, lane, bytes);
        }
    }

    fn closed(&mut self) -> Vec<ConnId> {
        self.pull();
        std::mem::take(&mut self.gone)
    }

    fn kick(&mut self, conn: ConnId) {
        if let Ok(who) = u32::try_from(conn) {
            self.queues.remove(&who);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingStamp, Stamp};
    use std::io::Write;
    use std::path::Path;
    use std::time::{Duration, Instant, UNIX_EPOCH};

    /// The stamp the session would see, once its editor task has answered.
    fn stamp(path: &Path) -> Option<Stamp> {
        let pending = PendingStamp::ask(Some(path));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(answer) = pending.get() {
                return answer;
            }
            assert!(Instant::now() < deadline, "the stamp task did not answer");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_same_size_level_change_within_one_second_invalidates_the_stamp() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"level").unwrap();
        let start = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        file.as_file().set_modified(start).unwrap();
        let before = stamp(file.path()).unwrap();
        assert_eq!(before.0, 5);
        let later = start + Duration::from_millis(250);
        file.as_file().set_modified(later).unwrap();
        // Some filesystems only record whole seconds.
        if file.as_file().metadata().unwrap().modified().unwrap() == later {
            assert_eq!(
                stamp(file.path()),
                Some((5, Some(1_700_000_000_250_000_000)))
            );
            assert_ne!(stamp(file.path()), Some(before));
        }
        let path = file.path().to_owned();
        file.close().unwrap();
        assert_eq!(stamp(&path), None);
    }
}
