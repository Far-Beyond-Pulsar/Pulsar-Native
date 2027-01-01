//! Saving and loading games, the same for every host.
//!
//! **Save** ([`TickLoop::save_game`], scripts: `save::save`): after the script
//! phase, what changed since the level loaded is cloned
//! (`save::capture`); a worker compares it with the level file and writes the
//! slot (`save::encode`, `save::store`), and the tick that finds it done
//! announces `GameSaved`. Writes happen one at a time, in the order asked,
//! and the end of the session waits for them.
//!
//! **Load** ([`TickLoop::load_game`], `save::load`) is a level load
//! (`tick::levels`) whose level file is patched with the save, with one more
//! stage: once the level is whole and before anything of it begins, the
//! saved values are written onto it. The script driver then restores the
//! variables around `begin_play` (`scripting::driver::restore`) and announces
//! `GameLoaded`. A save that cannot be read leaves the game as it is.
//!
//! **A server that keeps its world** saves it all the time: [`keep`].
//!
//! **Levels left earlier** are kept the same way, in memory: [`left`].
//!
//! See `docs/public/docs/engine-dev/gameplay/save-games.md`.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use engine_backend::scene::game_process;
use engine_backend::scene::level_streaming::{layers, LevelStreaming};
use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_content::ContentRoot;
use pulsar_events::builtin::{GameLoaded, GameSaved};
use pulsar_events::gamma::Channel;
use pulsar_scenedb::World;

use super::levels::{read_level, viewed_from, SavedLevel};
use super::zones::Zoned;
use super::TickLoop;
use crate::save::capture::{capture_objects, frames_of, Capture, Savable};
use crate::save::format::SaveData;
use crate::save::session::with_session;
use crate::save::store::{check_slot, file_name};
use crate::save::track::ChangeTracker;
use crate::save::{encode, SaveStore, SlotInfo};

mod auto;
mod keep;
mod left;

/// How long the end of a session waits for the saves that are being written.
pub(super) const SAVE_LIMIT: Duration = Duration::from_secs(30);

/// One thing to do off the tick.
enum Job {
    Write(Box<WriteJob>),
    Delete { store: SaveStore, slot: String },
    Leave(Box<LeaveJob>),
}

/// A save to make at the end of the tick.
struct SaveRequest {
    slot: String,
    /// Another place than the game's own.
    store: Option<SaveStore>,
    /// Told how it went.
    reply: Option<Sender<Result<(), String>>>,
}

struct WriteJob {
    store: SaveStore,
    content: ContentRoot,
    /// The file the level is read from, when not its own.
    source: Option<PathBuf>,
    /// The slot is one of the game's own.
    own: bool,
    info: SlotInfo,
    capture: Capture,
    /// The levels left before it.
    left: Vec<left::LeftLevel>,
    reply: Option<Sender<Result<(), String>>>,
}

/// Compare a level that was left with its file.
struct LeaveJob {
    content: ContentRoot,
    source: Option<PathBuf>,
    level: String,
    capture: Capture,
    state: Arc<OnceLock<Arc<SaveData>>>,
}

/// Which [`Job`] is done, and on what.
enum Done {
    Written {
        slot: String,
        not_saved: Vec<String>,
    },
    Deleted {
        slot: String,
    },
    Left {
        level: String,
    },
}

/// `capture` against the file of `level`, as a load reads it.
fn compare(
    content: &ContentRoot,
    level: &str,
    source: Option<PathBuf>,
    capture: Capture,
) -> Result<SaveData, String> {
    let file = read_level(content, level, source)
        .map_err(|error| format!("its level could not be read: {error}"))?;
    encode::compare(file, level, &capture)
}

impl Job {
    fn run(self) -> (Done, Result<(), String>) {
        match self {
            Self::Write(job) => {
                profiling::profile_scope!("save::write");
                let mut not_saved = Vec::new();
                let written = compare(&job.content, &job.info.level, job.source, job.capture)
                    .and_then(|mut data| {
                        // The jobs before this one are through with them.
                        data.left = left::saved_levels(&job.left);
                        not_saved.clone_from(&data.not_saved);
                        job.store
                            .write(&job.info, &data)
                            .map_err(|error| error.to_string())
                    });
                if job.own && written.is_ok() {
                    game_process::save_written(job.store.dir(), &file_name(&job.info.slot));
                }
                if let Some(reply) = job.reply {
                    let _ = reply.send(written.clone());
                }
                (
                    Done::Written {
                        slot: job.info.slot,
                        not_saved,
                    },
                    written,
                )
            }
            Self::Delete { store, slot } => {
                let deleted = store.delete(&slot).map_err(|error| error.to_string());
                if deleted.is_ok() {
                    game_process::save_deleted(store.dir(), &file_name(&slot));
                }
                (Done::Deleted { slot }, deleted)
            }
            Self::Leave(job) => {
                profiling::profile_scope!("save::leave");
                let left = compare(&job.content, &job.level, job.source, job.capture).map(|data| {
                    let _ = job.state.set(Arc::new(data));
                });
                (Done::Left { level: job.level }, left)
            }
        }
    }
}

/// The saves of one tick loop; see the module doc.
#[derive(Default)]
pub(crate) struct SaveFlow {
    /// Where the saves are, when the host says so.
    dir: Option<PathBuf>,
    /// What changed since the level loaded; `None` with no level.
    tracker: Option<ChangeTracker>,
    /// Slots to save at the end of this tick's script phase.
    requested: Vec<SaveRequest>,
    running: Option<Receiver<(Done, Result<(), String>)>>,
    waiting: VecDeque<Job>,
    left: left::LeftLevels,
    /// Where the world is kept as it is played (a dedicated server).
    keep: Option<keep::Keep>,
    played: Duration,
    auto: Option<auto::Autosave>,
}

impl SaveFlow {
    /// Whether a job is not done yet.
    pub(super) fn busy(&self) -> bool {
        self.running.is_some() || !self.waiting.is_empty()
    }

    /// Read what play changed. To be called while the world is played, for a
    /// change that is not read in time makes every object count as changed.
    pub(super) fn follow(&mut self, world: &World) {
        if let Some(tracker) = &mut self.tracker {
            tracker.follow(world);
        }
    }

    /// What the layers that were unloaded just now had changed and lost is not to
    /// be written down any more. `zoned` keeps what of them went to another zone.
    pub(super) fn follow_unloads(
        &mut self,
        world: &World,
        streaming: &mut LevelStreaming,
        zoned: &mut Option<Zoned>,
    ) {
        streaming.follow_unloads(world);
        let Some(mut unloaded) = streaming.take_unloaded() else {
            return;
        };
        if let Some(zoned) = zoned {
            for id in zoned.forget_ended(&mut unloaded) {
                streaming.went_elsewhere(id);
            }
        }
        if let Some(tracker) = &mut self.tracker {
            tracker.forget_the_gone(world, &|id| unloaded.objects.contains(id));
        }
    }

    /// Whether a server writes this world down as it is played.
    pub(super) fn keeps_world(&self) -> bool {
        self.keep.is_some()
    }

    /// Bring parts of the level in and out of `world` with `step`: what it does
    /// is not a change of play's. `is_out` says of an object's id that its part
    /// is out afterwards, and `is_changed` that play changed it before.
    pub(super) fn around_streaming<S>(
        &mut self,
        world: &mut World,
        parts: &mut S,
        step: impl FnOnce(&mut World, &mut S),
        is_out: impl Fn(&World, &S, &str) -> bool,
        is_changed: impl Fn(&S, &str) -> bool,
    ) {
        self.follow(world);
        step(world, parts);
        if let Some(tracker) = &mut self.tracker {
            // Nothing of the session streams.
            let savable = Savable::new(world, HashSet::new());
            tracker.follow_streaming(
                world,
                &|object| savable.is(object),
                &|id| is_out(world, parts, id),
                &|id| is_changed(parts, id),
            );
        }
    }
}

impl TickLoop {
    /// Keep the saves in `dir` instead of the game's own place for them
    /// ([`SaveStore::of_content`]). Call it before the game starts.
    pub fn set_save_dir(&mut self, dir: impl Into<PathBuf>) {
        self.saves.dir = Some(dir.into());
    }

    /// The save slots of this game; `None` before any content is installed.
    /// A server that keeps its world has no slots.
    pub fn save_store(&self) -> Option<SaveStore> {
        if self.saves.keep.is_some() {
            return None;
        }
        match &self.saves.dir {
            Some(dir) => Some(SaveStore::at(dir)),
            None => Some(SaveStore::of_content(&self.content_for_levels()?)),
        }
    }

    /// Where a server of this game keeps whom it refuses, also one that has no
    /// slots; `None` before any content is installed.
    pub(crate) fn refused_players_file(&self) -> Option<std::path::PathBuf> {
        let folder = match &self.saves.dir {
            Some(dir) => dir.clone(),
            None => {
                let store = SaveStore::of_content(&self.content_for_levels()?);
                store.dir().to_path_buf()
            }
        };
        Some(folder.join(crate::net::REFUSED_FILE))
    }

    /// Tell the component systems where the player's own files go, once.
    pub(super) fn publish_player_folder(&mut self) {
        use pulsar_component_lifecycle::PlayerFolder;
        if self
            .component_runtime
            .scope()
            .resource::<PlayerFolder>()
            .is_some()
        {
            return;
        }
        // Beside the folder of the saves.
        let folder = self
            .save_store()
            .and_then(|saves| Some(saves.dir().parent()?.to_path_buf()));
        if let Some(folder) = folder {
            self.component_runtime
                .scope_mut()
                .insert_resource(PlayerFolder(folder));
        }
    }

    /// Save the game to `slot` at the end of the next tick's script phase
    /// (scripts: at the end of this one's). `GameSaved` says how it went. A
    /// server that keeps its world writes it then, and `slot` only tells the
    /// answers apart.
    pub fn save_game(&mut self, slot: impl Into<String>) {
        self.saves.requested.push(SaveRequest {
            slot: slot.into(),
            store: None,
            reply: None,
        });
    }

    /// [`save_game`](Self::save_game) in `store` instead of the game's own
    /// place, for a host that goes on from it itself. The answer comes in a
    /// later tick.
    pub fn save_game_in(
        &mut self,
        store: SaveStore,
        slot: impl Into<String>,
    ) -> Receiver<Result<(), String>> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.saves.requested.push(SaveRequest {
            slot: slot.into(),
            store: Some(store),
            reply: Some(reply),
        });
        answer
    }

    /// Load the game saved in `slot`, at the next tick. It replaces the level
    /// being played, like [`request_level`](Self::request_level); `GameLoaded`
    /// says how it went.
    pub fn load_game(&mut self, slot: impl Into<String>) {
        let slot = slot.into();
        let refused = if !self.net_role().has_authority() {
            Some("only the server loads a game".to_owned())
        } else if self.saves.keep.is_some() {
            Some("this server keeps its world and has no saved games".to_owned())
        } else if let Err(error) = check_slot(&slot) {
            Some(error.to_string())
        } else if self.saves.busy() {
            // The slot may be the one being written.
            None
        } else {
            match self.save_store() {
                Some(store) => store.info(&slot).err().map(|error| error.to_string()),
                None => Some("no game content is installed".into()),
            }
        };
        match refused {
            Some(error) => self.game_not_loaded(slot, error),
            None => self.request_saved_game(slot, None),
        }
    }

    /// [`load_game`](Self::load_game) from `store` instead of the game's own
    /// place.
    pub fn load_game_from(&mut self, store: SaveStore, slot: impl Into<String>) {
        let slot = slot.into();
        match store.info(&slot) {
            Ok(_) => self.request_saved_game(slot, Some(store)),
            Err(error) => self.game_not_loaded(slot, error.to_string()),
        }
    }

    /// Delete the save in `slot`.
    pub fn delete_save(&mut self, slot: impl Into<String>) {
        let slot = slot.into();
        if let Some(store) = self.save_store() {
            self.start_save_job(Job::Delete { store, slot });
        } else {
            tracing::warn!(%slot, "Delete Save: there are no saved games here");
        }
    }

    pub(super) fn game_not_loaded(&mut self, slot: String, error: String) {
        let message = format!("Load Game '{slot}' failed: {error}");
        tracing::error!("{message}");
        self.save_problem(message);
        self.events
            .publish(Channel::Global, GameLoaded { slot, error });
    }

    fn game_not_saved(&mut self, slot: String, error: String) {
        let message = format!("Save Game '{slot}' failed: {error}");
        tracing::error!("{message}");
        self.save_problem(message);
        self.events
            .publish(Channel::Global, GameSaved { slot, error });
    }

    fn save_problem(&mut self, message: String) {
        self.tell_problem(pulsar_events::ProblemSeverity::Error, message);
    }

    /// The save or the load went well but for one thing.
    fn save_warning(&mut self, message: String) {
        self.tell_problem(pulsar_events::ProblemSeverity::Warning, message);
    }

    /// Say what of a save could not be put back into the level.
    pub(super) fn not_restored(&mut self, problems: Vec<String>) {
        for problem in problems {
            self.save_warning(format!("Not as it was saved: {problem}"));
        }
    }

    fn tell_problem(&mut self, severity: pulsar_events::ProblemSeverity, message: String) {
        if self.collect_problems {
            self.script_problems.push(pulsar_events::ScriptProblem {
                severity,
                message,
                ..Default::default()
            });
        }
    }

    /// Tell the natives where the saves are and how long the game has been
    /// played, before scripts run.
    pub(super) fn sync_save_session(&mut self, elapsed: Duration) {
        self.saves.played += elapsed;
        if let Some(auto) = &mut self.saves.auto {
            auto.since += elapsed;
        }
        let played = self.saves.played.as_secs_f64();
        let store = self.scene_store.read_traced();
        crate::scripting::graphics_natives::attach(&store.world, &self.control);
        let known = with_session(&store.world, |session| {
            session.play_seconds = played;
            session.store.is_some()
        });
        if !known {
            let saves = self.save_store();
            with_session(&store.world, |session| session.store = saves);
        }
    }

    /// The level is whole in `world` and nothing of it began: follow its
    /// changes from here. `saved`: what it was put back to.
    pub(super) fn follow_changes(&mut self, saved: Option<&SavedLevel>) {
        profiling::profile_scope!("TickLoop::follow_changes");
        let store = self.scene_store.read_traced();
        let world = &store.world;
        let savable = Savable::new(world, self.session_objects(world));
        let mut tracker = ChangeTracker::open(world, &|object| savable.is(object));
        if let Some(saved) = saved {
            tracker.seed(world, &saved.save);
        }
        if self.saves.keep.is_some() {
            tracker.follow_recent(world);
        }
        let game = saved.and_then(|saved| saved.game.as_ref());
        if let Some(game) = game {
            self.saves.played = Duration::try_from_secs_f64(game.play_seconds).unwrap_or_default();
        }
        with_session(world, |session| {
            session.loaded = game.map(|game| game.slot.clone());
        });
        drop(store);
        self.saves.tracker = Some(tracker);
        self.zone_begins();
        self.keep_begins(saved.is_none());
    }

    /// The level is ending: its changes are nobody's any more.
    pub(super) fn forget_changes(&mut self) {
        self.saves.tracker = None;
    }

    fn session_objects(&self, world: &World) -> HashSet<pulsar_scenedb::Entity> {
        self.scripts.as_ref().map_or_else(HashSet::new, |driver| {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .game_instance_objects(world)
        })
    }

    /// Read this tick's changes, before the world's change window closes.
    pub(super) fn read_changes(&mut self) {
        if let Some(tracker) = &mut self.saves.tracker {
            let store = self.scene_store.read_traced();
            tracker.follow(&store.world);
        }
    }

    /// Take the saves asked for since the last tick, and move the written
    /// ones along.
    pub(super) fn advance_saves(&mut self) {
        let not_restored = self.scripts.as_ref().map_or_else(Vec::new, |driver| {
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut driver.not_restored)
        });
        self.not_restored(not_restored);
        self.request_autosave();
        for SaveRequest { slot, store, reply } in std::mem::take(&mut self.saves.requested) {
            // A host's own save is one also where the world is kept.
            if let (Some(keep), None) = (&mut self.saves.keep, &store) {
                keep.asked.push(slot);
                continue;
            }
            match self.capture_game(&slot, store) {
                Ok(job) => self.start_save_job(Job::Write(Box::new(WriteJob { reply, ..job }))),
                Err(error) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(error.clone()));
                    }
                    self.game_not_saved(slot, error);
                }
            }
        }
        self.poll_save_jobs(false);
        self.advance_keep();
    }

    fn capture_game(&mut self, slot: &str, store: Option<SaveStore>) -> Result<WriteJob, String> {
        profiling::profile_scope!("TickLoop::capture_game");
        if !self.net_role().has_authority() {
            return Err("only the server saves a game".into());
        }
        check_slot(slot).map_err(|error| error.to_string())?;
        let own = store.is_none();
        let store = store
            .or_else(|| self.save_store())
            .ok_or("no game content is installed")?;
        let content = self
            .content_for_levels()
            .ok_or("no game content is installed")?;
        let level = self.levels.current_level().map(str::to_owned);
        let (Some(level), Some(capture)) = (level, self.capture_level(false)) else {
            return Err("no level is being played".into());
        };
        Ok(WriteJob {
            store,
            content,
            source: self.levels.source_of(&level),
            own,
            info: self.save_info(slot.to_owned(), level),
            capture,
            left: self.saves.left.snapshot(),
            reply: None,
        })
    }

    /// What is said of a save made now in `level`.
    fn save_info(&self, slot: String, level: String) -> SlotInfo {
        SlotInfo {
            slot,
            level,
            saved_at: crate::clock::SystemTime::now()
                .duration_since(crate::clock::UNIX_EPOCH)
                .map_or(0, |now| now.as_secs()),
            play_seconds: self.saves.played.as_secs_f64(),
            newer: false,
        }
    }

    /// Let plugins write what they keep elsewhere into their components
    /// (`BeforeSaveRegistration`), before those are captured.
    fn write_components(&mut self) {
        if self.zoned.is_some() || self.saves.tracker.is_none() {
            return;
        }
        let hooks = engine_backend::scene::game_hooks::before_save_hooks();
        if hooks.is_empty() {
            return;
        }
        profiling::profile_scope!("TickLoop::write_components");
        let mut store = self.scene_store.write_in_turn();
        for hook in hooks {
            (hook.before_save)(&mut store.world, self.component_runtime.scope_mut());
        }
    }

    /// Clone what changed in the level being played; `None` with none.
    /// `leaving`: the player goes to another level.
    fn capture_level(&mut self, leaving: bool) -> Option<Capture> {
        profiling::profile_scope!("TickLoop::capture_level");
        self.write_components();
        let started = crate::clock::Instant::now();
        let scene = self.scene_store.read_traced();
        let world = &scene.world;
        if let Some(streaming) = &mut self.levels.streaming {
            self.saves.follow_unloads(world, streaming, &mut self.zoned);
        }
        let tracker = self.saves.tracker.as_mut()?;
        tracker.follow(world);
        tracker.forget_the_dead(world);
        let mut driver = self
            .scripts
            .as_ref()
            .map(|d| d.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let session = driver.as_ref();
        let session =
            session.map_or_else(HashSet::new, |driver| driver.game_instance_objects(world));
        // The player here is saved with the level; the others apart from it,
        // so each finds what is theirs when they come back.
        let players = driver.as_ref().map_or_else(HashSet::new, |driver| {
            if leaving {
                driver.player_objects(world)
            } else {
                driver.remote_player_objects(world)
            }
        });
        let mut savable = Savable::new(world, session).without(players);
        if leaving {
            savable = savable.leaving();
        }
        let mut capture = capture_objects(world, tracker, &savable);
        if let Some(streaming) = &self.levels.streaming {
            capture.changed_out = streaming.changed_out();
            capture.leave_out(|id| streaming.is_to_be_forgotten(id));
        }
        capture.layers = layers::set_by_play(world);
        capture.frames = frames_of(world);
        if !leaving {
            // A level entered again is entered where it starts.
            capture.viewed_from = viewed_from(world, &self.view_targets);
        }
        if let Some(driver) = &mut driver {
            driver.capture_scripts(world, &savable, &mut capture);
            driver.capture_players(world, !leaving, &mut capture);
        }
        tracing::info!(
            leaving,
            objects = capture.objects.len(),
            scripts = capture.scripts.len(),
            gone = capture.gone.len(),
            players = capture.players.len(),
            took_us = started.elapsed().as_micros() as u64,
            "Level captured"
        );
        Some(capture)
    }

    fn start_save_job(&mut self, job: Job) {
        self.saves.waiting.push_back(job);
        // A blocking loop has it done when the tick ends.
        self.poll_save_jobs(self.levels.is_blocking());
    }

    /// Start the next job when none runs, and announce the finished ones;
    /// with `wait`, until all are done.
    pub(super) fn poll_save_jobs(&mut self, wait: bool) {
        loop {
            if self.saves.running.is_none() {
                let Some(job) = self.saves.waiting.pop_front() else {
                    return;
                };
                let (send, receive) = std::sync::mpsc::channel();
                if wait {
                    let _ = send.send(job.run());
                } else {
                    // Handed over through a cell, so a thread that does not
                    // start leaves the job here to run.
                    let job = Arc::new(std::sync::Mutex::new(Some(job)));
                    let take = |job: &std::sync::Mutex<Option<Job>>| {
                        job.lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .take()
                    };
                    let (theirs, reply) = (Arc::clone(&job), send.clone());
                    let spawned = editor_task_queue::spawn_thread(
                        editor_task_queue::ThreadSpec::new(
                            "save-game",
                            editor_task_queue::ThreadRole::Io,
                        )
                        .owner("pulsar_game"),
                        move || {
                            if let Some(job) = take(&theirs) {
                                let _ = reply.send(job.run());
                            }
                        },
                    );
                    if let Err(error) = spawned {
                        tracing::warn!("No thread to save on ({error}); saving on the tick");
                        if let Some(job) = take(&job) {
                            let _ = send.send(job.run());
                        }
                    }
                }
                self.saves.running = Some(receive);
            }
            let Some(running) = &self.saves.running else {
                return;
            };
            let done = if wait {
                running.recv().ok()
            } else {
                match running.try_recv() {
                    Ok(done) => Some(done),
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
                }
            };
            self.saves.running = None;
            self.save_job_done(done);
        }
    }

    /// Wait for the writes that are left, for `within` at most. A write that
    /// is not done by then is given up: the slot keeps what it held, as when
    /// the game is killed, and the game still ends.
    pub(super) fn finish_save_jobs(&mut self, within: Duration) {
        let give_up = crate::clock::Instant::now() + within;
        loop {
            self.poll_save_jobs(false);
            let Some(running) = &self.saves.running else {
                return;
            };
            let done = match running
                .recv_timeout(give_up.saturating_duration_since(crate::clock::Instant::now()))
            {
                Ok(done) => Some(done),
                Err(RecvTimeoutError::Disconnected) => None,
                Err(RecvTimeoutError::Timeout) => {
                    tracing::error!(
                        waiting = self.saves.waiting.len(),
                        "A save was not written within {within:?}; the game ends without it"
                    );
                    self.saves.running = None;
                    self.saves.waiting.clear();
                    return;
                }
            };
            self.saves.running = None;
            self.save_job_done(done);
        }
    }

    fn save_job_done(&mut self, done: Option<(Done, Result<(), String>)>) {
        with_session(&self.scene_store.read_traced().world, |session| {
            session.slots_changed();
        });
        let Some((done, result)) = done else {
            return self.game_not_saved(String::new(), "the save thread ended early".into());
        };
        match (done, result) {
            (Done::Written { slot, not_saved }, Ok(())) => {
                tracing::info!(%slot, "Game saved");
                for problem in not_saved {
                    self.save_warning(format!("Save Game '{slot}' left out {problem}"));
                }
                self.events.publish(
                    Channel::Global,
                    GameSaved {
                        slot,
                        error: String::new(),
                    },
                );
            }
            (Done::Written { slot, .. }, Err(error)) => self.game_not_saved(slot, error),
            (Done::Deleted { slot }, Ok(())) => tracing::info!(%slot, "Save deleted"),
            (Done::Deleted { slot }, Err(error)) => {
                tracing::error!("Delete Save '{slot}' failed: {error}");
            }
            (Done::Left { .. }, Ok(())) => {}
            (Done::Left { level }, Err(error)) => self.saves.left.failed(&level, &error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pulsar_component_lifecycle::PlayerFolder;

    use crate::prelude::{TickLoop, TickMode};

    #[test]
    fn the_end_of_a_session_does_not_wait_for_a_save_that_hangs() {
        let mut game = TickLoop::new(TickMode::default(), 0);
        // A write that never answers.
        let (_writing, answer) = std::sync::mpsc::channel();
        game.saves.running = Some(answer);
        let started = std::time::Instant::now();
        game.finish_save_jobs(Duration::from_millis(100));
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(game.saves.running.is_none());
    }

    #[test]
    fn component_systems_know_where_the_players_files_go() {
        let home = tempfile::tempdir().unwrap();
        let mut game = TickLoop::new(TickMode::default(), 0);
        game.set_save_dir(home.path().join("saves"));
        game.tick_once();
        assert_eq!(
            game.session().scope().resource::<PlayerFolder>(),
            Some(&PlayerFolder(home.path().to_path_buf()))
        );
    }
}
