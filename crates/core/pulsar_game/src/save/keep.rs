//! A world that outlives the server's process: everything a saved game holds,
//! as keys and values in a store (`pulsar_world_store`), so a cut writes only
//! what is new since the one before.
//!
//! ```text
//! session                     which level is played, for how long, the numbers of the levels
//! level/<n>/about             how many objects play spawned, where it was seen from, the layers
//!                             play set
//! level/<n>/object/<id>       ObjectState
//! level/<n>/log/...            the entries of components' logs ([`blocks`])
//! level/<n>/gone/<id>         an object of the level that is gone
//! level/<n>/script/<id>       SavedState
//! level/<n>/sublevel/<id>     the level a display showed
//! player/<n>/<identity>       SaveData of a player, as `SaveData::players` has it
//! zone/own                    which zone of a divided world this is (`zones::moves`)
//! zone/known/<zone>           how far it is with another zone
//! zone/parcel/<zone>/<number> what goes there
//! zone/ended/<id>             an object of the level that was destroyed here
//! zone/went/<identity>        a player who was here and went on elsewhere: how often other zones
//!                             had begun anew by then
//! ```
//!
//! The values are JSON, compressed when that is shorter ([`pack`]). A level
//! that starts over gets a new number and the old one is cleared, so nothing
//! of its earlier life can be found under it.
//!
//! **A cut is one batch.** It has the world, the levels left and the players
//! as they were at the end of one tick, and the store writes all of it or
//! nothing. A thing that went from one player to another is therefore never
//! with both or with neither, whenever the process is killed.
//!
//! A batch the store refused is kept and joined with the next.
//!
//! [`Keeper`] is the side of the store: it runs on a thread of its own
//! ([`run`]). The tick loop's side is `tick::saves::keep`.

mod away;
pub(super) mod blocks;
mod packed;
mod zone;

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::PreparedLevelFile;
use pulsar_content::ContentRoot;
use pulsar_world_store::{Batch, Store, StoreError};
use serde::{Deserialize, Serialize};

use blocks::{read_block, Blocks, Logs};
use packed::{damaged, hash_of, parse, plain, Encode};
pub(crate) use packed::{pack, unpack};
use zone::{went_key, went_when};

use super::capture::Capture;
use super::encode::{compare_changed, Encoded};
use super::format::SaveData;
use super::news::News;
use super::store::SlotInfo;
use crate::clock::Instant;
use crate::scripting::driver::Found;
use crate::tick::levels::{read_level, same_level};
use crate::zones::moves::{Kept, MovesCut};
use crate::zones::Zone;

/// The version of the keys and values. 2: a layer that was unloaded is an object,
/// not a word. 3: the entries of logs are values of their own.
const FORMAT_VERSION: u32 = 3;
/// The version of a world that has no such entries: an older game reads it.
const FORMAT_WITHOUT_LOGS: u32 = 2;

const SESSION: &str = "session";
#[derive(Debug, thiserror::Error)]
pub(crate) enum KeepError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the world in the store is damaged: {0}")]
    Damaged(String),
    #[error("the world was kept by a newer version of the game (format {0})")]
    Newer(u32),
    #[error("{0}")]
    Level(String),
}

/// What the store knows besides the levels.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Session {
    format: u32,
    played: SlotInfo,
    levels: BTreeMap<String, u32>,
    /// The last number given to a level.
    last: u32,
}

impl Session {
    fn number(&self, level: &str) -> Option<u32> {
        (self.levels.iter())
            .find(|(name, _)| same_level(name, level))
            .map(|(_, number)| *number)
    }
}

/// The world at the end of one tick.
pub(crate) struct Cut {
    pub content: ContentRoot,
    /// The file the level is read from, when not its own.
    pub source: Option<PathBuf>,
    pub info: SlotInfo,
    pub news: News,
    /// The other levels, as they were left.
    pub left: Vec<Arc<SaveData>>,
    /// Players who were there when a level was left: nothing of theirs is in
    /// it any more. The level, and who they are.
    pub travelled: Vec<(String, String)>,
    /// What went to other zones, and what came from them.
    pub moves: Option<MovesCut>,
}

/// What the tick loop asks of the store's thread, answered in order.
pub(crate) enum Order {
    /// `level` begins; `anew`: not as it was left.
    Begin {
        level: String,
        anew: bool,
    },
    Cut(Box<Cut>),
    /// What the player `identity` left in `level`. `era` comes back with it.
    Player {
        era: u64,
        level: String,
        identity: String,
    },
    /// Which players of a search have something in `level`.
    Has {
        level: String,
        ask: HasAsk,
    },
    /// Some of those who left something in `level`, but for `here`.
    Away {
        level: String,
        here: HashSet<String>,
    },
}

/// The players a zone looks for (`zones::search`), in its search `number`.
pub(crate) struct HasAsk {
    pub by: Zone,
    pub number: u64,
    pub players: Vec<String>,
}

pub(crate) enum Answer {
    /// `ask`, with only those the store has.
    Has {
        by: Zone,
        number: u64,
        has: Result<Vec<String>, KeepError>,
    },
    Cut(Result<Written, KeepError>),
    Player {
        era: u64,
        identity: String,
        found: Result<Found, KeepError>,
    },
    /// Nobody: there is none.
    Away(Result<Vec<(String, SaveData)>, KeepError>),
}

/// What a cut wrote.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Written {
    pub values: usize,
    pub bytes: usize,
    pub took: Duration,
}

/// Do what is ordered until nobody can order any more.
pub(crate) fn run(mut keeper: Keeper, orders: &Receiver<Order>, answers: &Sender<Answer>) {
    while let Ok(order) = orders.recv() {
        let answer = match order {
            Order::Begin { level, anew } => {
                keeper.begin(&level, anew);
                continue;
            }
            Order::Cut(cut) => Answer::Cut(keeper.cut(*cut)),
            Order::Player {
                era,
                level,
                identity,
            } => Answer::Player {
                found: keeper.player(&level, &identity),
                era,
                identity,
            },
            Order::Has { level, ask } => Answer::Has {
                by: ask.by,
                number: ask.number,
                has: keeper.has_players(&level, ask.players),
            },
            Order::Away { level, here } => Answer::Away(keeper.away(&level, &here)),
        };
        if answers.send(answer).is_err() {
            return;
        }
    }
}

/// The world in its store; see the module doc.
pub(crate) struct Keeper {
    store: Box<dyn Store>,
    session: Session,
    /// The hash of every value of the levels, and of the players seen since the
    /// server started, as they are in the store once `pending` is.
    written: BTreeMap<String, u128>,
    /// The same of components' logs.
    logs: Logs,
    /// The levels left, as they were last written.
    left: Vec<Arc<SaveData>>,
    /// What the store does not have yet.
    pending: Batch,
    /// The level being played, as the cuts told of it.
    level: Capture,
    /// What of it is not in `pending` yet: the objects that changed, and those
    /// that are not in it any more; `all`: whatever is there.
    unwritten: Unwritten,
    /// The file of the level being played, by its name.
    file: Option<(String, PreparedLevelFile)>,
    /// The zone the store has, until the tick loop takes it.
    zone: Option<Kept>,
    /// Who left something, as far as [`Keeper::away`] did not tell of them.
    away: Vec<String>,
}

#[derive(Default)]
struct Unwritten {
    all: bool,
    changed: HashSet<String>,
    left: Vec<String>,
}

impl Keeper {
    /// The world in `store`: what a saved game would hold of it, the players
    /// left out; `None` when it is new.
    pub(crate) fn open(
        store: Box<dyn Store>,
    ) -> Result<(Self, Option<(SlotInfo, SaveData)>), KeepError> {
        let mut keeper = Self {
            store,
            session: Session::default(),
            written: BTreeMap::new(),
            logs: Logs::new(),
            left: Vec::new(),
            pending: Batch::default(),
            level: Capture::default(),
            unwritten: Unwritten::default(),
            file: None,
            zone: None,
            away: Vec::new(),
        };
        let Some(session) = keeper.store.get(SESSION)? else {
            return Ok((keeper, None));
        };
        let session: Session = unpack(SESSION, &session)?;
        if session.format > FORMAT_VERSION {
            return Err(KeepError::Newer(session.format));
        }
        let mut played = None;
        let mut left = Vec::new();
        for (level, number) in &session.levels {
            let save = keeper.read_level(level, *number)?;
            if same_level(level, &session.played.level) {
                played = Some(save);
            } else {
                left.push(save);
            }
        }
        let mut played = played.ok_or_else(|| {
            KeepError::Damaged(format!("the level '{}' is missing", session.played.level))
        })?;
        played.left = left;
        let info = session.played.clone();
        keeper.session = session;
        keeper.zone = keeper.read_zone()?;
        Ok((keeper, Some((info, played))))
    }

    fn read_level(&mut self, level: &str, number: u32) -> Result<SaveData, KeepError> {
        let prefix = format!("level/{number}/");
        let mut save = SaveData::default();
        let mut damaged = None;
        let mut blocks = Blocks::new();
        let written = &mut self.written;
        self.store.scan(&prefix, &mut |key, value| {
            let short = &key[prefix.len()..];
            let read = match short.strip_prefix("log/") {
                Some(block) => read_block(&mut blocks, block, &value).map(|()| None),
                None => read_value(&mut save, short, &value).map(Some),
            };
            match read {
                Ok(hash) => written.extend(hash.map(|hash| (key.to_owned(), hash))),
                Err(error) => damaged = Some(error),
            }
        })?;
        save.level = level.to_owned();
        if let Some(error) = damaged {
            return Err(error);
        }
        self.fill_logs(number, &mut save, blocks)?;
        Ok(save)
    }

    /// `level` begins. `anew`: whatever is known of it is over.
    pub(crate) fn begin(&mut self, level: &str, anew: bool) {
        if anew {
            self.forget(level);
        }
        self.number_of(level);
    }

    fn number_of(&mut self, level: &str) -> u32 {
        self.session.number(level).unwrap_or_else(|| {
            self.session.last += 1;
            let number = self.session.last;
            self.session.levels.insert(level.to_owned(), number);
            number
        })
    }

    fn forget(&mut self, level: &str) {
        let Some(number) = self.session.number(level) else {
            return;
        };
        self.session.levels.retain(|_, other| *other != number);
        self.left.retain(|left| !same_level(&left.level, level));
        self.logs.retain(|(of, _), _| *of != number);
        for prefix in [format!("level/{number}/"), format!("player/{number}/")] {
            self.written.retain(|key, _| !key.starts_with(&prefix));
            (self.pending.values).retain(|key, _| !key.starts_with(&prefix));
            self.pending.clear.push(prefix);
        }
    }

    /// Write the world as it is in `cut`.
    pub(crate) fn cut(&mut self, cut: Cut) -> Result<Written, KeepError> {
        profiling::profile_scope!("save::keep_cut");
        let started = Instant::now();
        let level = cut.info.level.clone();
        self.write_left(&level, &cut);
        self.hear(cut.news);
        let file = self.level_file(&cut.content, &level, cut.source)?;
        self.write_played(&level, file)?;
        self.session.format = match self.logs.is_empty() {
            true => FORMAT_WITHOUT_LOGS,
            false => FORMAT_VERSION,
        };
        self.session.played = cut.info;
        let session = self.session.clone();
        self.put(SESSION.to_owned(), &session)?;
        if let Some(moves) = cut.moves {
            self.write_moves(moves)?;
        }

        let bytes = self.pending.values.values().flatten().map(Vec::len).sum();
        let values = self.pending.values.len();
        self.store.commit(&self.pending)?;
        self.pending = Batch::default();
        Ok(Written {
            values,
            bytes,
            took: started.elapsed(),
        })
    }

    fn hear(&mut self, news: News) {
        self.unwritten.all |= news.whole;
        let (changed, left) = self.level.hear(news);
        for id in left {
            self.unwritten.changed.remove(&id);
            self.unwritten.left.push(id);
        }
        self.unwritten.changed.extend(changed);
    }

    /// Put what changed in the level being played, `level`, into the next
    /// batch.
    fn write_played(&mut self, level: &str, file: PreparedLevelFile) -> Result<(), KeepError> {
        let changed = &self.unwritten.changed;
        let Encoded { save, same, gone } =
            compare_changed(file, level, &self.level, changed).map_err(KeepError::Level)?;
        let number = self.number_of(level);
        let prefix = format!("level/{number}/");
        if self.unwritten.all {
            self.write_level(number, &save, &[""])?;
        } else {
            let gone = self.unwritten.left.iter().chain(&same);
            let gone: Vec<String> = gone.cloned().collect();
            for id in gone {
                self.remove(format!("{prefix}object/{id}"));
                self.forget_logs(number, &id);
            }
            // These are all there; the others are the ones that changed.
            self.write_level(number, &save, &["gone/", "script/"])?;
        }
        self.unwritten = Unwritten::default();
        self.level.away.clear();
        self.level.gone = gone;
        for player in self.level.players.values_mut() {
            // They are compared whole, with nothing that would bring it back.
            player.gone.clear();
        }
        Ok(())
    }

    fn remove(&mut self, key: String) {
        if self.written.remove(&key).is_some() {
            self.pending.values.insert(key, None);
        }
    }

    /// The file of `level`: it does not change while a server runs.
    fn level_file(
        &mut self,
        content: &ContentRoot,
        level: &str,
        source: Option<PathBuf>,
    ) -> Result<PreparedLevelFile, KeepError> {
        if let Some((_, file)) = self.file.as_ref().filter(|(name, _)| name == level) {
            return Ok(file.clone());
        }
        let file = read_level(content, level, source)
            .map_err(|error| KeepError::Level(format!("its level could not be read: {error}")))?;
        self.file = Some((level.to_owned(), file.clone()));
        Ok(file)
    }

    /// Bring the levels that are not played in line with `cut`.
    fn write_left(&mut self, played: &str, cut: &Cut) {
        let known: Vec<String> = self.session.levels.keys().cloned().collect();
        for level in known {
            let still = same_level(&level, played)
                || cut.left.iter().any(|left| same_level(&left.level, &level));
            if !still {
                self.forget(&level);
            }
        }
        for (level, identity) in &cut.travelled {
            if let Some(number) = self.session.number(level) {
                let key = player_key(number, identity);
                self.written.remove(&key);
                self.pending.values.insert(key, None);
            }
        }
        for save in &cut.left {
            if self.left.iter().any(|before| Arc::ptr_eq(before, save)) {
                continue;
            }
            let number = self.number_of(&save.level);
            if let Err(error) = self.write_level(number, save, &[""]) {
                tracing::error!("Not all of how '{}' was left is kept: {error}", save.level);
            }
        }
        self.left.clone_from(&cut.left);
    }

    /// Make the store hold `save` under `number`. What begins with one of
    /// `complete` and is not in `save` goes; the rest stays as it is. Players
    /// always do: those `save` does not have are not here.
    fn write_level(
        &mut self,
        number: u32,
        save: &SaveData,
        complete: &[&str],
    ) -> Result<(), KeepError> {
        let prefix = format!("level/{number}/");
        let mut stale: HashSet<String> = HashSet::new();
        for complete in complete {
            let begins = format!("{prefix}{complete}");
            let known = self.written.range(begins.clone()..).map(|(key, _)| key);
            stale.extend(known.take_while(|key| key.starts_with(&begins)).cloned());
        }
        let mut write = |keeper: &mut Self, key: String, value: &dyn Encode| {
            stale.remove(&key);
            keeper.put(key, value)
        };
        // An object whose log cannot be written is left out: its record would
        // count entries that are not there.
        let mut failed = None;
        let about = SaveData {
            viewed_from: save.viewed_from.clone(),
            layers: save.layers.clone(),
            layers_shared: save.layers_shared.clone(),
            spawn_serial: save.spawn_serial,
            frames: save.frames.clone(),
            rules: save.rules.clone(),
            ..SaveData::default()
        };
        write(self, format!("{prefix}about"), &about)?;
        for (id, object) in &save.objects {
            let key = format!("{prefix}object/{id}");
            write(self, key.clone(), object)?;
            if let Err(error) = self.write_logs(number, id, object) {
                self.remove(key);
                self.forget_logs(number, id);
                failed = Some(error);
            }
        }
        for id in &save.destroyed {
            write(self, format!("{prefix}gone/{id}"), &true)?;
        }
        for (id, state) in &save.scripts {
            write(self, format!("{prefix}script/{id}"), state)?;
        }
        for (owner, level) in &save.sublevels {
            write(self, format!("{prefix}sublevel/{owner}"), level)?;
        }
        for (identity, player) in &save.players {
            write(self, player_key(number, identity), player)?;
        }
        let objects = format!("{prefix}object/");
        for key in stale {
            if let Some(id) = key.strip_prefix(&objects) {
                self.forget_logs(number, id);
            }
            self.remove(key);
        }
        failed.map_or(Ok(()), Err)
    }

    fn put(&mut self, key: String, value: &dyn Encode) -> Result<(), KeepError> {
        let json = value.json().map_err(|error| damaged(&key, error))?;
        let hash = hash_of(&json);
        if self.written.get(&key) == Some(&hash) {
            return Ok(());
        }
        self.pending.values.insert(key.clone(), Some(pack(json)));
        self.written.insert(key, hash);
        Ok(())
    }

    /// What the player `identity` left in `level`.
    pub(crate) fn player(&mut self, level: &str, identity: &str) -> Result<Found, KeepError> {
        let Some(number) = self.session.number(level) else {
            return Ok(Found::default());
        };
        let key = player_key(number, identity);
        let record = self.get(&key)?.map(|value| unpack(&key, &value));
        let record = record.transpose()?;
        let went_on = match record {
            Some(_) => None,
            None => self.get(&went_key(identity))?,
        };
        let went_on = went_on.map(|value| went_when(&value));
        Ok(Found { record, went_on })
    }

    /// Those of `players` who left something in `level`, or play there.
    fn has_players(
        &mut self,
        level: &str,
        mut players: Vec<String>,
    ) -> Result<Vec<String>, KeepError> {
        let Some(number) = self.session.number(level) else {
            return Ok(Vec::new());
        };
        let mut error = None;
        players.retain(|player| match self.get(&player_key(number, player)) {
            Ok(value) => value.is_some(),
            Err(why) => {
                error = Some(why);
                false
            }
        });
        error.map_or(Ok(players), |error| Err(error.into()))
    }

    /// The value of `key` as it is once the next batch is written.
    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        match self.pending.values.get(key) {
            Some(value) => Ok(value.clone()),
            None => self.store.get(key),
        }
    }
}

/// The value `value` of `key`, as it was before it was packed.
#[cfg(test)]
pub(super) fn plain_bytes(key: &str, value: &[u8]) -> Vec<u8> {
    plain(key, value).unwrap().into_owned()
}

fn player_key(number: u32, identity: &str) -> String {
    format!("player/{number}/{identity}")
}

/// Put the value of `key`, which is one of a level's, into `save`. Returns its
/// hash.
fn read_value(save: &mut SaveData, key: &str, value: &[u8]) -> Result<u128, KeepError> {
    let json = plain(key, value)?;
    let (what, id) = key.split_once('/').unwrap_or((key, ""));
    let id = id.to_owned();
    match what {
        "about" => {
            let about: SaveData = parse(key, &json)?;
            save.viewed_from = about.viewed_from;
            save.layers = about.layers;
            save.layers_shared = about.layers_shared;
            save.spawn_serial = about.spawn_serial;
            save.frames = about.frames;
            save.rules = about.rules;
        }
        "object" => {
            save.objects.insert(id, parse(key, &json)?);
        }
        "gone" => {
            save.destroyed.insert(id);
        }
        "script" => {
            save.scripts.insert(id, parse(key, &json)?);
        }
        "sublevel" => {
            save.sublevels.insert(id, parse(key, &json)?);
        }
        // A newer game's.
        _ => {}
    }
    Ok(hash_of(&json))
}
