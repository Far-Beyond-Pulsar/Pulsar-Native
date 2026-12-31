//! A dedicated server that keeps its world: every few seconds, when a script
//! saves the game and when it stops, all that changed is written to a store
//! (`save::keep`), and a server that starts goes on where the last one was,
//! also after a crash.
//!
//! The tick clones what a cut holds, as it does for a saved game, and a thread
//! compares and writes it. One cut is on its way at a time: when the store is
//! slow, the next cut comes later and holds more.
//!
//! `Save Game` is a cut now, and `GameSaved` comes when it is on the disk. A
//! game tells its players that a trade worked when it hears that: everything
//! that belongs to it is in one cut, so after a crash it happened for both or
//! for neither.
//!
//! What a player who is not here owns stays in the store, however many they
//! are, and is read when they come (`scripting::driver::kept`).

use std::collections::{BTreeMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::level_streaming::layers;
use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_events::builtin::GameSaved;
use pulsar_events::gamma::Channel;
use pulsar_world_store::{Store, StoreError};

use super::super::zones::Zoned;
use super::left::left_states;
use crate::clock::Instant;
use crate::save::capture::{frames_of, Capture};
use crate::save::format::SaveData;
use crate::save::keep::{run, Answer, Cut, HasAsk, KeepError, Keeper, Order};
use crate::save::news::{gather, LastCut, News};
use crate::save::track::ChangeTracker;
use crate::save::SlotInfo;
use crate::scripting::driver::Going;
use crate::tick::TickLoop;
use crate::zones::moves::Kept;
use crate::zones::Zone;

/// Cuts that scripts ask for are at least this far apart.
const APART: Duration = Duration::from_millis(100);

/// How long after a cut that failed the next one is tried.
const RETRY: Duration = Duration::from_secs(2);

/// How long the server waits for its last cut when it stops.
const LAST_CUT: Duration = Duration::from_secs(60);

/// The tick's side of a kept world; see the module doc.
pub(super) struct Keep {
    orders: Sender<Order>,
    answers: Receiver<Answer>,
    every: Duration,
    /// The world as the last server left it, until it is loaded.
    before: Option<Arc<(SlotInfo, SaveData)>>,
    /// When the last cut was made, or tried.
    last: Instant,
    /// What scripts called the saves the cut on its way answers.
    on_its_way: Option<Vec<String>>,
    /// The same, for the next cut.
    pub(super) asked: Vec<String>,
    failed: bool,
    /// Who went on from which level since the last cut.
    travelled: Vec<(String, String)>,
    /// The store is another server's now.
    lost: Option<String>,
    /// What the store's thread knows of the objects.
    last_cut: LastCut,
    /// Whether the store had a world, and the zone it was of.
    zone: Option<(bool, Option<Kept>)>,
}

impl super::SaveFlow {
    /// Whether the store had a world, and the zone that was of; once.
    pub(in crate::tick) fn take_kept_zone(&mut self) -> Option<(bool, Option<Kept>)> {
        self.keep.as_mut()?.zone.take()
    }

    pub(in crate::tick) fn tracker(&self) -> Option<&ChangeTracker> {
        self.tracker.as_ref()
    }
}

impl TickLoop {
    /// Keep the world in the store at `place` (`pulsar_world_store::open`),
    /// and write what changed every `every`. Call it before the game starts.
    /// Returns whether a world is there already: load it with
    /// [`request_kept_world`](Self::request_kept_world).
    pub fn keep_world(&mut self, place: &str, every: Duration) -> Result<bool, StartKeepError> {
        self.keep_world_in(pulsar_world_store::open(place)?, every)
    }

    /// [`keep_world`](Self::keep_world) in a store that is open.
    pub fn keep_world_in(
        &mut self,
        store: Box<dyn Store>,
        every: Duration,
    ) -> Result<bool, StartKeepError> {
        let place = store.place().to_owned();
        let (mut keeper, before) = Keeper::open(store)?;
        let zone = Some((before.is_some(), keeper.take_zone()));
        tracing::info!(%place, known = before.is_some(), "This server keeps its world");
        let (orders, theirs) = std::sync::mpsc::channel();
        let (answer, answers) = std::sync::mpsc::channel();
        editor_task_queue::spawn_thread(
            editor_task_queue::ThreadSpec::new("keep-world", editor_task_queue::ThreadRole::Io)
                .owner("pulsar_game"),
            move || run(keeper, &theirs, &answer),
        )
        .map_err(|error| StartKeepError::Thread(error.to_string()))?;
        let known = before.is_some();
        self.saves.keep = Some(Keep {
            orders,
            answers,
            every,
            before: before.map(Arc::new),
            last: Instant::now(),
            on_its_way: None,
            asked: Vec::new(),
            failed: false,
            travelled: Vec::new(),
            lost: None,
            last_cut: LastCut::default(),
            zone,
        });
        Ok(known)
    }

    /// The world as the last server left it; once.
    pub(in crate::tick) fn take_kept_world(&mut self) -> Option<Arc<(SlotInfo, SaveData)>> {
        self.saves.keep.as_mut()?.before.take()
    }

    /// Whether the store has one zone of a world on several servers.
    pub fn has_kept_zone(&self) -> bool {
        let keep = self.saves.keep.as_ref();
        let zone = keep.and_then(|keep| keep.zone.as_ref());
        zone.is_some_and(|(_, kept)| kept.is_some())
    }

    /// Why this server must stop: another one keeps its world now, and
    /// nothing it does is written any more.
    pub fn world_lost(&self) -> Option<&str> {
        self.saves.keep.as_ref()?.lost.as_deref()
    }

    /// `failed` of what is saved could not be put back: a server that keeps its
    /// world stops, so what is in the store stays as it is.
    pub(in crate::tick) fn logs_not_restored(&mut self, failed: &[String]) {
        if failed.is_empty() {
            return;
        }
        let failed = failed.join("; ");
        match &mut self.saves.keep {
            Some(keep) => {
                let why = format!("the world in the store is damaged, and left as it is: {failed}");
                keep.lost.get_or_insert(why);
            }
            None => self.save_problem(format!("Not all of the saved game is there: {failed}")),
        }
    }

    /// Whether every save scripts asked for is answered.
    #[cfg(test)]
    pub(crate) fn is_kept(&self) -> bool {
        let keep = self.saves.keep.as_ref().unwrap();
        let answered = keep.on_its_way.as_ref().is_none_or(Vec::is_empty);
        self.saves.requested.is_empty() && keep.asked.is_empty() && answered
    }

    /// Make the next cut whole.
    #[cfg(test)]
    pub(crate) fn forget_last_cut(&mut self) {
        let tracker = self.saves.tracker.as_mut().unwrap();
        tracker.recent.as_mut().unwrap().incomplete = true;
    }

    /// A level begins. `anew`: it is not as it was left.
    pub(super) fn keep_begins(&mut self, anew: bool) {
        let Some(level) = self.levels.current_level().map(str::to_owned) else {
            return;
        };
        let Some(keep) = &self.saves.keep else {
            return;
        };
        // A thread that ended is noticed at the next cut.
        let _ = keep.orders.send(Order::Begin { level, anew });
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .keep_records();
        }
    }

    /// `level` is left, as it is in `capture`.
    pub(super) fn keep_leaves(&mut self, level: &str, capture: &Capture) {
        if let Some(keep) = &mut self.saves.keep {
            let players = capture.travelled.iter();
            keep.travelled
                .extend(players.map(|player| (level.to_owned(), player.clone())));
        }
    }

    /// Take what the store answered, ask for the players who came, and make a
    /// cut when it is time.
    pub(crate) fn advance_keep(&mut self) {
        if self.saves.keep.is_none() {
            return;
        }
        while let Some(answer) = self.next_answer() {
            self.take_answer(answer);
        }
        self.ask_for_players();
        let Some(keep) = &self.saves.keep else {
            return;
        };
        let since = keep.last.elapsed();
        let may = keep.on_its_way.is_none() && keep.lost.is_none();
        let may = may
            && since
                >= if keep.failed {
                    RETRY
                } else {
                    APART.min(keep.every)
                };
        let due = keep.failed || since >= keep.every || !keep.asked.is_empty();
        if may && self.can_cut() {
            if let Some(here) = self.asks_who_is_away(due) {
                self.ask_who_is_away(here);
            }
            let leaving = self.leaving(due);
            let more = self.zoned.as_ref().is_some_and(Zoned::has_more_to_give);
            if due || more || !leaving.is_empty() {
                self.make_cut(leaving);
            }
        }
        self.advance_zone();
    }

    /// What the store's thread says next, if it said anything.
    fn next_answer(&mut self) -> Option<Answer> {
        let keep = self.saves.keep.as_mut()?;
        match keep.answers.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                let why = "the thread that keeps the world ended";
                keep.lost.get_or_insert_with(|| why.to_owned());
                None
            }
        }
    }

    fn take_answer(&mut self, answer: Answer) {
        let others_began = self.others_began();
        let may_have_forgotten = self.may_have_forgotten();
        let Some(keep) = &mut self.saves.keep else {
            return;
        };
        match answer {
            Answer::Player {
                era,
                identity,
                found,
            } => {
                let found = found.map(|mut found| {
                    if found.record.is_none() && may_have_forgotten {
                        // As if they had gone on before any other zone began anew:
                        // all zones are asked for them.
                        found.went_on.get_or_insert(0);
                    }
                    found
                });
                let found = found.map_err(|error| {
                    // They wait: a new start would write over what they own.
                    tracing::error!("A player waits, what is theirs cannot be read: {error}");
                });
                if let Some(driver) = &self.scripts {
                    driver
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .take_record(era, identity, found, others_began);
                }
            }
            Answer::Has { by, number, has } => {
                let has = has.map_err(|error| {
                    tracing::error!("Whether a player is here cannot be read: {error}");
                });
                self.hear_who_is_kept(by, number, has.ok());
            }
            Answer::Away(away) => {
                let away = away.map_err(|error| {
                    // The zone keeps them until they can be read.
                    tracing::error!("What players left cannot be read: {error}");
                });
                self.hear_who_is_away(away.ok());
            }
            Answer::Cut(Ok(written)) => {
                keep.failed = false;
                if let Some(zoned) = &mut self.zoned {
                    zoned.moves_are_kept();
                }
                tracing::debug!(
                    values = written.values,
                    bytes = written.bytes,
                    took_ms = written.took.as_secs_f64() * 1e3,
                    "World kept"
                );
                for slot in keep.on_its_way.take().unwrap_or_default() {
                    let error = String::new();
                    self.events
                        .publish(Channel::Global, GameSaved { slot, error });
                }
            }
            Answer::Cut(Err(error)) => {
                keep.failed = true;
                let message = error.to_string();
                tracing::error!("The world is not kept: {message}");
                if let KeepError::Store(StoreError::Taken(_)) = error {
                    keep.lost = Some(message.clone());
                }
                for slot in keep.on_its_way.take().unwrap_or_default() {
                    self.game_not_saved(slot, message.clone());
                }
            }
        }
    }

    fn ask_for_players(&mut self) {
        let (Some(keep), Some(driver)) = (&self.saves.keep, &self.scripts) else {
            return;
        };
        let Some(level) = self.levels.current_level() else {
            return;
        };
        let mut driver = driver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (era, identity) in driver.wanted_records() {
            let _ = keep.orders.send(Order::Player {
                era,
                level: level.to_owned(),
                identity,
            });
        }
    }

    /// Ask who left something here, but for those of `here`.
    fn ask_who_is_away(&self, here: HashSet<String>) {
        let level = self.levels.current_level().map(str::to_owned);
        if let (Some(keep), Some(level)) = (&self.saves.keep, level) {
            let _ = keep.orders.send(Order::Away { level, here });
        }
    }

    /// Ask which of the players another zone looks for the store has.
    pub(in crate::tick) fn ask_who_is_kept(&self, ask: HasAsk) {
        let level = self.levels.current_level().map(str::to_owned);
        if let (Some(keep), Some(level)) = (&self.saves.keep, level) {
            let _ = keep.orders.send(Order::Has { level, ask });
        }
    }

    /// Whether there is a world, and it is as it should be.
    fn can_cut(&self) -> bool {
        let settled = self.scripts.as_ref().is_none_or(|driver| {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_settled()
        });
        // How a level was left must be known to go with this cut.
        settled
            && !self.saves.busy()
            && self.levels.current_level().is_some()
            && self.saves.tracker.is_some()
    }

    /// Hand the world as it is now to the store's thread, without what is
    /// `leaving` for other zones, if it [can be](Self::can_cut). Returns
    /// whether it did.
    fn make_cut(&mut self, leaving: BTreeMap<Zone, Going>) -> bool {
        profiling::profile_scope!("TickLoop::make_cut");
        let level = self.levels.current_level().map(str::to_owned);
        let (Some(level), Some(content)) = (level, self.content_for_levels()) else {
            return false;
        };
        self.write_components();
        let went = self.depart(leaving);
        let Some(news) = self.gather_news() else {
            return false;
        };
        let cut = Cut {
            content,
            source: self.levels.source_of(&level),
            info: self.save_info(String::new(), level),
            news,
            left: left_states(&self.saves.left.snapshot()),
            travelled: Vec::new(),
            moves: self.cut_moves(&went),
        };
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .hand_over_records();
        }
        let Some(keep) = &mut self.saves.keep else {
            return false;
        };
        let went = went.into_iter().map(|who| (cut.info.level.clone(), who));
        keep.travelled.extend(went);
        let cut = Cut {
            travelled: std::mem::take(&mut keep.travelled),
            ..cut
        };
        keep.last = Instant::now();
        keep.on_its_way = Some(std::mem::take(&mut keep.asked));
        // A thread that ended is noticed when it does not answer.
        let _ = keep.orders.send(Order::Cut(Box::new(cut)));
        true
    }

    /// What changed in the level being played since the last cut; `None` with
    /// none.
    fn gather_news(&mut self) -> Option<News> {
        let started = Instant::now();
        let scene = self.scene_store.read_traced();
        let world = &scene.world;
        if let Some(streaming) = &mut self.levels.streaming {
            self.saves.follow_unloads(world, streaming, &mut self.zoned);
        }
        let streaming = self.levels.streaming.as_ref();
        let forgets = streaming.filter(|streaming| streaming.has_to_forget());
        let keep = self.saves.keep.as_mut()?;
        let tracker = self.saves.tracker.as_mut()?;
        if forgets.is_some() {
            // What is left out was in the cut before.
            tracker.cut_whole();
        }
        tracker.follow(world);
        let driver = self.scripts.as_ref();
        let driver = driver.map(|d| d.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let places = driver.as_ref().map(|driver| driver.places(world));
        let places = places.unwrap_or_default();
        let mut news = gather(world, tracker, &places, &mut keep.last_cut);
        if let Some(streaming) = &self.levels.streaming {
            news.capture.changed_out = streaming.changed_out();
        }
        news.capture.layers = layers::set_by_play(world);
        news.capture.layers_shared = layers::shared(world);
        news.capture.frames = frames_of(world);
        if let Some(streaming) = forgets {
            news.capture
                .leave_out(|id| streaming.is_to_be_forgotten(id));
            // One that stays all the same is in the next.
            tracker.cut_whole();
        }
        if let Some(driver) = &driver {
            driver.add_to_news(world, &places, &mut news);
        }
        keep.last_cut.places = places.of;
        tracing::debug!(
            whole = news.whole,
            objects = news.capture.objects.len(),
            scripts = news.capture.scripts.len(),
            players = news.capture.players.len(),
            took_us = started.elapsed().as_micros() as u64,
            "Cut gathered"
        );
        Some(news)
    }

    /// The server stops: write the world as it is now, and wait until it is on
    /// the disk. The players must still be there.
    pub(in crate::tick) fn close_kept_world(&mut self) {
        if self.saves.keep.is_none() {
            return;
        }
        profiling::profile_scope!("TickLoop::close_kept_world");
        let give_up = Instant::now() + LAST_CUT;
        self.await_cut(give_up);
        while self.world_lost().is_none() && self.can_cut() && self.make_cut(BTreeMap::new()) {
            self.await_cut(give_up);
            let failed = self.saves.keep.as_ref().is_some_and(|keep| keep.failed);
            if !failed {
                tracing::info!("The world is kept");
                break;
            }
            if Instant::now() + RETRY >= give_up {
                tracing::error!("The last seconds of the world are lost");
                break;
            }
            std::thread::sleep(RETRY);
        }
        self.saves.keep = None;
    }

    fn await_cut(&mut self, give_up: Instant) {
        while let Some(keep) = &mut self.saves.keep {
            if keep.on_its_way.is_none() {
                return;
            }
            let left = give_up.saturating_duration_since(Instant::now());
            match keep.answers.recv_timeout(left) {
                Ok(answer) => self.take_answer(answer),
                Err(_) => {
                    let why = "the store does not answer";
                    keep.lost.get_or_insert_with(|| why.to_owned());
                    keep.on_its_way = None;
                }
            }
        }
    }
}

/// Why a server cannot keep its world.
#[derive(Debug, thiserror::Error)]
pub enum StartKeepError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{0}")]
    World(String),
    #[error("no thread to keep the world on: {0}")]
    Thread(String),
}

impl From<KeepError> for StartKeepError {
    fn from(error: KeepError) -> Self {
        Self::World(error.to_string())
    }
}
