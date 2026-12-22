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
//! See `.agents/SAVE_GAMES.md`.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use engine_backend::scene::level_streaming::LevelStreaming;
use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_content::ContentRoot;
use pulsar_events::builtin::{GameLoaded, GameSaved};
use pulsar_events::gamma::Channel;
use pulsar_scenedb::World;

use super::levels::{read_level, viewed_from};
use super::TickLoop;
use crate::save::capture::{capture_objects, Capture, Savable};
use crate::save::format::SaveData;
use crate::save::session::with_session;
use crate::save::store::check_slot;
use crate::save::track::ChangeTracker;
use crate::save::{encode, SaveStore, SlotInfo};

/// One thing to do in the save folder, off the tick.
enum Job {
    Write(Box<WriteJob>),
    Delete { store: SaveStore, slot: String },
}

struct WriteJob {
    store: SaveStore,
    content: ContentRoot,
    /// The file the level is read from, when not its own.
    source: Option<PathBuf>,
    info: SlotInfo,
    capture: Capture,
}

/// What came of a [`Job`].
struct Done {
    slot: String,
    /// The job was a write.
    saved: bool,
    error: Option<String>,
}

impl Job {
    fn run(self) -> Done {
        match self {
            Self::Write(job) => {
                profiling::profile_scope!("save::write");
                let slot = job.info.slot.clone();
                let written = read_level(&job.content, &job.info.level, job.source.clone())
                    .map_err(|error| format!("its level could not be read: {error}"))
                    .and_then(|(_, level)| {
                        let data = encode::encode(job.capture, &job.info.level, &level);
                        job.store
                            .write(&job.info, &data)
                            .map_err(|error| error.to_string())
                    });
                Done {
                    slot,
                    saved: true,
                    error: written.err(),
                }
            }
            Self::Delete { store, slot } => Done {
                error: store.delete(&slot).err().map(|error| error.to_string()),
                slot,
                saved: false,
            },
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
    requested: Vec<String>,
    running: Option<Receiver<Done>>,
    waiting: VecDeque<Job>,
    played: Duration,
}

impl SaveFlow {
    /// Whether something is still on its way to disk.
    pub(super) fn busy(&self) -> bool {
        self.running.is_some() || !self.waiting.is_empty()
    }

    /// Bring parts of the level in and out of `world` with `step`: what it does
    /// is not a change of play's.
    pub(super) fn around_streaming(
        &mut self,
        world: &mut World,
        streaming: &mut LevelStreaming,
        step: impl FnOnce(&mut World, &mut LevelStreaming),
    ) {
        if let Some(tracker) = &mut self.tracker {
            tracker.follow(world);
        }
        step(world, streaming);
        if let Some(tracker) = &mut self.tracker {
            // Nothing of the session streams.
            let savable = Savable::new(world, HashSet::new());
            tracker.follow_streaming(world, &|object| savable.is(object), &|id| {
                streaming.is_streamed_out(id)
            });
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
    pub fn save_store(&self) -> Option<SaveStore> {
        match &self.saves.dir {
            Some(dir) => Some(SaveStore::at(dir)),
            None => Some(SaveStore::of_content(&self.content_for_levels()?)),
        }
    }

    /// Save the game to `slot` at the end of the next tick's script phase
    /// (scripts: at the end of this one's). `GameSaved` says how it went.
    pub fn save_game(&mut self, slot: impl Into<String>) {
        self.saves.requested.push(slot.into());
    }

    /// Load the game saved in `slot`, at the next tick. It replaces the level
    /// being played, like [`request_level`](Self::request_level); `GameLoaded`
    /// says how it went.
    pub fn load_game(&mut self, slot: impl Into<String>) {
        let slot = slot.into();
        let refused = if !self.net_role().has_authority() {
            Some("only the server loads a game".to_owned())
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
            None => self.request_saved_game(slot),
        }
    }

    /// Delete the save in `slot`.
    pub fn delete_save(&mut self, slot: impl Into<String>) {
        let slot = slot.into();
        if let Some(store) = self.save_store() {
            self.start_save_job(Job::Delete { store, slot });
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
        if self.collect_problems {
            self.script_problems.push(pulsar_events::ScriptProblem {
                severity: pulsar_events::ProblemSeverity::Error,
                message,
                ..Default::default()
            });
        }
    }

    /// Tell the natives where the saves are and how long the game has been
    /// played, before scripts run.
    pub(super) fn sync_save_session(&mut self, elapsed: Duration) {
        self.saves.played += elapsed;
        let played = self.saves.played.as_secs_f64();
        let store = self.scene_store.read_traced();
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
    /// changes from here. `saved`: the game it was loaded from.
    pub(super) fn follow_changes(&mut self, saved: Option<(&SlotInfo, &SaveData)>) {
        profiling::profile_scope!("TickLoop::follow_changes");
        let store = self.scene_store.read_traced();
        let world = &store.world;
        let savable = Savable::new(world, self.session_objects(world));
        let mut tracker = ChangeTracker::open(world, &|object| savable.is(object));
        if let Some((info, save)) = saved {
            tracker.seed(world, save);
            self.saves.played = Duration::try_from_secs_f64(info.play_seconds).unwrap_or_default();
        }
        with_session(world, |session| {
            session.loaded = saved.map(|(info, _)| info.slot.clone());
        });
        drop(store);
        self.saves.tracker = Some(tracker);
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
        for slot in std::mem::take(&mut self.saves.requested) {
            match self.capture_game(&slot) {
                Ok(job) => self.start_save_job(Job::Write(Box::new(job))),
                Err(error) => self.game_not_saved(slot, error),
            }
        }
        self.poll_save_jobs(false);
    }

    fn capture_game(&mut self, slot: &str) -> Result<WriteJob, String> {
        profiling::profile_scope!("TickLoop::capture_game");
        if !self.net_role().has_authority() {
            return Err("only the server saves a game".into());
        }
        check_slot(slot).map_err(|error| error.to_string())?;
        let store = self.save_store().ok_or("no game content is installed")?;
        let content = self
            .content_for_levels()
            .ok_or("no game content is installed")?;
        let level = self.levels.current_level().map(str::to_owned);
        let (Some(level), Some(tracker)) = (level, &mut self.saves.tracker) else {
            return Err("no level is being played".into());
        };
        let started = std::time::Instant::now();
        let scene = self.scene_store.read_traced();
        let world = &scene.world;
        tracker.follow(world);
        tracker.forget_the_dead(world);
        let mut driver = self
            .scripts
            .as_ref()
            .map(|d| d.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let session = driver
            .as_ref()
            .map_or_else(HashSet::new, |driver| driver.game_instance_objects(world));
        let savable = Savable::new(world, session);
        let mut capture = capture_objects(world, tracker, &savable);
        capture.viewed_from = viewed_from(world, &self.view_targets);
        if let Some(driver) = &mut driver {
            driver.capture_scripts(world, &savable, &mut capture);
        }
        tracing::info!(
            slot,
            objects = capture.objects.len(),
            scripts = capture.scripts.len(),
            gone = capture.gone.len(),
            took_us = started.elapsed().as_micros() as u64,
            "Game captured"
        );
        Ok(WriteJob {
            store,
            content,
            source: self.levels.source_of(&level),
            info: SlotInfo {
                slot: slot.to_owned(),
                level,
                saved_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |now| now.as_secs()),
                play_seconds: self.saves.played.as_secs_f64(),
            },
            capture,
        })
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
                    let job = std::sync::Arc::new(std::sync::Mutex::new(Some(job)));
                    let take = |job: &std::sync::Mutex<Option<Job>>| {
                        job.lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .take()
                    };
                    let (theirs, reply) = (std::sync::Arc::clone(&job), send.clone());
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

    fn save_job_done(&mut self, done: Option<Done>) {
        with_session(&self.scene_store.read_traced().world, |session| {
            session.slots_changed();
        });
        match done {
            None => self.game_not_saved(String::new(), "the save thread ended early".into()),
            Some(Done {
                slot,
                saved,
                error: None,
            }) => {
                tracing::info!(%slot, saved, "Save slot updated");
                if saved {
                    self.events.publish(
                        Channel::Global,
                        GameSaved {
                            slot,
                            error: String::new(),
                        },
                    );
                }
            }
            Some(Done {
                slot,
                saved: true,
                error: Some(error),
            }) => self.game_not_saved(slot, error),
            Some(Done {
                slot,
                error: Some(error),
                ..
            }) => tracing::error!("Delete Save '{slot}' failed: {error}"),
        }
    }
}
