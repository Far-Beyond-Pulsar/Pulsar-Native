//! The save slots on disk: one `<slot>.save` file each, and the one before it
//! as `<slot>.save.old`.
//!
//! A file is a fixed header, a small JSON [`SlotInfo`] that a load menu reads
//! without the rest, and the zstd-compressed body:
//!
//! ```text
//! "PULSAVE\0"  8 bytes
//! version      u32 le   FORMAT_VERSION
//! info length  u32 le
//! body length  u64 le   as stored
//! checksum     u128 le  xxh3 of info + body
//! info         JSON SlotInfo
//! body         u64 le length of the JSON, then zstd(JSON SaveData)
//! ```
//!
//! With entries of components' logs ([`super::logs`]) it is version 3, and has
//! them behind the JSON:
//!
//! ```text
//! body         u64 le length of the JSON, u64 le length of the zstd, zstd(JSON),
//!              then parts: u32 le which log, u32 le length of the entries,
//!              u32 le length of the zstd, zstd(entries)
//! ```
//!
//! The logs are counted from 0, in the order of the objects in the JSON.
//!
//! A save is written whole beside the slot, as `<slot>.save.new`, before the
//! slot's file becomes the `.old` one and it takes that file's name. So a full
//! disk changes nothing, and a crash at any moment leaves a save that loads. A
//! file that does not check out is not loaded: the `.old` one is, with a
//! warning.
//!
//! A slot that a newer version of the game wrote is listed as
//! [`newer`](SlotInfo::newer), and neither loaded nor written over.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use pulsar_class::replication::{Entries, Heads};
use pulsar_content::ContentRoot;
use serde::{Deserialize, Serialize};

use super::format::SaveData;
use super::keep::blocks;
use super::logs::{logs_of, logs_to_fill, SavedLog};
use super::report::SaveReport;

const MAGIC: &[u8; 8] = b"PULSAVE\0";
/// 2: a layer that was unloaded is an object, not a word. 3: the entries of logs
/// are behind the JSON.
const FORMAT_VERSION: u32 = 3;
/// The version of a save that has no such entries: an older game reads it.
const FORMAT_WITHOUT_LOGS: u32 = 2;
const HEADER: usize = 8 + 4 + 4 + 8 + 16;
/// Longest slot name, in characters.
const MAX_SLOT_NAME: usize = 64;
/// More than any [`SlotInfo`] needs; a longer one is a broken file.
const MAX_INFO: usize = 64 * 1024;
/// Largest JSON body read back: a broken length must not take the machine's
/// memory.
const MAX_BODY: u64 = 2 * 1024 * 1024 * 1024;

/// Entries go in parts of about this many bytes.
const PART: usize = 1024 * 1024;
/// Largest part read back.
const MAX_PART: usize = 64 * 1024 * 1024;

/// The folder of the slots in the player's data folder.
pub(super) const SAVES: &str = "saves";
/// The folder of what Blueprints write, beside it.
const FILES: &str = "files";
const EXTENSION: &str = "save";
const PREVIOUS: &str = "save.old";
/// A save on its way into its slot.
const STAGED: &str = "save.new";

/// The name of `slot`'s file.
pub(crate) fn file_name(slot: &str) -> String {
    format!("{slot}.{EXTENSION}")
}

/// What a load menu shows of a slot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlotInfo {
    #[serde(skip)]
    pub slot: String,
    /// The level it was saved in, content-relative.
    pub level: String,
    /// When, in seconds since the Unix epoch.
    pub saved_at: u64,
    /// Seconds played, over every session that led to it.
    pub play_seconds: f64,
    /// A newer version of the game made it, and this one cannot load it or
    /// save over it. The rest is what this version can read of it.
    #[serde(skip)]
    pub newer: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("`{0}` is not a slot name (1 to {MAX_SLOT_NAME} letters, digits, spaces, `-` or `_`)")]
    BadSlot(String),
    #[error("there is no save in slot `{0}`")]
    Missing(String),
    #[error("the save is damaged: {0}")]
    Damaged(String),
    #[error("the save was made by a newer version of the game (format {0})")]
    Newer(u32),
    #[error("{0}")]
    Disk(String),
}

/// Where the game whose content is `content` keeps what can be made again: the
/// player's cache folder for a packaged game, the project's `.pulsar/cache`
/// when run from the project. `None`: the player has no home folder.
pub(crate) fn cache_folder(content: &ContentRoot) -> Option<PathBuf> {
    if !content.is_packaged() {
        return Some(content.root().join(".pulsar/cache"));
    }
    let name = game_folder(&content.settings().name);
    project_folder(dirs::cache_dir(), &name, "cache")
}

/// The player's data folder for the released game `name` that stays on this
/// computer: its logs and crash reports. `None`: the player has no home folder.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(crate) fn local_folder(name: &str) -> Option<PathBuf> {
    project_folder(dirs::data_local_dir(), &game_folder(name), "data")
}

/// The player's data folder for the packaged game `name`: its saves and
/// graphics options. `None`: the player has no home folder.
pub(super) fn data_folder(name: &str) -> Option<PathBuf> {
    project_folder(dirs::data_dir(), &game_folder(name), "data")
}

/// The folder of `game` below a per-user `base`, as `ProjectDirs::from("", "",
/// game)` of the `directories` crate named it: players' saves are there, so it
/// must not change. Windows alone has `windows_leaf` below it.
fn project_folder(base: Option<PathBuf>, game: &str, windows_leaf: &str) -> Option<PathBuf> {
    let base = base?;
    Some(if cfg!(windows) {
        base.join(game).join(windows_leaf)
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        base.join(game.replace(' ', "-"))
    } else {
        base.join(
            game.split_whitespace()
                .map(str::to_lowercase)
                .collect::<String>(),
        )
    })
}

/// Where the game whose content is `content` keeps the files that its
/// Blueprints write (`pulsar_std`'s File I/O nodes): beside the folder of its
/// saves ([`SaveStore::of_content`]).
pub(crate) fn files_folder(content: &ContentRoot) -> PathBuf {
    SaveStore::of_content(content).dir.with_file_name(FILES)
}

fn disk(error: anyhow::Error) -> SaveError {
    SaveError::Disk(format!("{error:#}"))
}

/// The save slots of one game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveStore {
    dir: PathBuf,
}

impl SaveStore {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Where the game whose content is `content` keeps its saves: a packaged
    /// game in the player's own data folder for it (named by the project's
    /// `name`), a game run from its project (Play-in-Editor, `cargo run`) in
    /// the project's `.pulsar/saves`.
    pub fn of_content(content: &ContentRoot) -> Self {
        if !content.is_packaged() {
            return Self::at(content.root().join(".pulsar/saves"));
        }
        let data = data_folder(&content.settings().name)
            // No home folder: beside the game.
            .unwrap_or_else(|| content.root().join(".."));
        Self::at(data.join(SAVES))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, slot: &str, extension: &str) -> Result<PathBuf, SaveError> {
        check_slot(slot)?;
        Ok(self.dir.join(format!("{slot}.{extension}")))
    }

    /// Write `data` as `slot`, replacing what it held. A save of a newer
    /// version of the game is not replaced: the player may go back to it.
    pub fn write(&self, info: &SlotInfo, data: &SaveData) -> Result<(), SaveError> {
        let file = self.file(&info.slot, EXTENSION)?;
        let previous = self.file(&info.slot, PREVIOUS)?;
        let staged = self.file(&info.slot, STAGED)?;
        // A damaged file must not push out the previous one, which may load.
        let held = match self.read_one(&info.slot, EXTENSION) {
            Err(error @ SaveError::Newer(_)) => return Err(error),
            Err(SaveError::Missing(_) | SaveError::Damaged(_)) => false,
            Ok(_) | Err(_) => true,
        };
        if !held {
            // Then the previous one is what the slot holds.
            if let Err(error @ SaveError::Newer(_)) = self.read_one(&info.slot, PREVIOUS) {
                return Err(error);
            }
        }
        let bytes = encode(info, data)?;
        virtual_fs::create_dir_all(&self.dir).map_err(disk)?;
        virtual_fs::write_file_atomically(&staged, &bytes).map_err(disk)?;
        let swapped = if held {
            virtual_fs::rename(&file, &previous)
        } else {
            Ok(())
        }
        .and_then(|()| virtual_fs::rename(&staged, &file));
        if swapped.is_err() {
            let _ = virtual_fs::delete_path(&staged);
        }
        swapped.map_err(disk)?;
        tracing::info!(
            slot = %info.slot,
            bytes = bytes.len(),
            objects = data.objects.len(),
            scripts = data.scripts.len(),
            not_saved = data.not_saved.len(),
            "Save written"
        );
        Ok(())
    }

    /// Read `slot`, or the save before it when its file is damaged or missing.
    pub fn read(&self, slot: &str) -> Result<(SlotInfo, SaveData), SaveError> {
        let (info, data, _) = self.read_sized(slot)?;
        Ok((info, data))
    }

    /// [`read`](Self::read), and the size of the file it was in.
    fn read_sized(&self, slot: &str) -> Result<(SlotInfo, SaveData, u64), SaveError> {
        let named = |(mut info, data, length): (SlotInfo, SaveData, u64)| {
            info.slot = slot.to_owned();
            (info, data, length)
        };
        let error = match self.read_one(slot, EXTENSION) {
            Ok(save) => return Ok(named(save)),
            // It holds nothing older worth going back to: the player's save
            // is fine, this game is too old for it.
            Err(error @ (SaveError::BadSlot(_) | SaveError::Newer(_))) => return Err(error),
            Err(error) => error,
        };
        match self.read_one(slot, PREVIOUS) {
            Ok(save) => {
                tracing::warn!(slot, "Loading the previous save of the slot: {error}");
                Ok(named(save))
            }
            Err(_) => Err(error),
        }
    }

    /// What the save that [`read`](Self::read) finds in `slot` consists of.
    /// Reads the whole file.
    pub fn report(&self, slot: &str) -> Result<SaveReport, SaveError> {
        let (info, data, length) = self.read_sized(slot)?;
        Ok(SaveReport::of(info, &data, length))
    }

    /// What `slot` says of itself, or the save before it. Reads only the head
    /// of the file.
    pub fn info(&self, slot: &str) -> Result<SlotInfo, SaveError> {
        let read = |extension| {
            let file = self.file(slot, extension)?;
            if !virtual_fs::is_file(&file) {
                return Err(SaveError::Missing(slot.to_owned()));
            }
            read_info(&file)
        };
        let mut info = match read(EXTENSION) {
            Err(error @ (SaveError::Damaged(_) | SaveError::Missing(_))) => {
                read(PREVIOUS).map_err(|_| error)?
            }
            other => other?,
        };
        info.slot = slot.to_owned();
        Ok(info)
    }

    fn read_one(
        &self,
        slot: &str,
        extension: &str,
    ) -> Result<(SlotInfo, SaveData, u64), SaveError> {
        let file = self.file(slot, extension)?;
        if !virtual_fs::is_file(&file) {
            return Err(SaveError::Missing(slot.to_owned()));
        }
        let bytes = virtual_fs::read_file(&file).map_err(disk)?;
        let (info, data) = decode(&bytes)?;
        Ok((info, data, bytes.len() as u64))
    }

    /// Delete `slot` and the save before it. Nothing to delete is no error.
    pub fn delete(&self, slot: &str) -> Result<(), SaveError> {
        for extension in [EXTENSION, PREVIOUS, STAGED] {
            let file = self.file(slot, extension)?;
            if virtual_fs::is_file(&file) {
                virtual_fs::delete_path(&file).map_err(disk)?;
            }
        }
        Ok(())
    }

    /// Every slot, the newest first. Reads only the head of each file.
    pub fn slots(&self) -> Vec<SlotInfo> {
        if !virtual_fs::is_dir(&self.dir) {
            return Vec::new();
        }
        let entries = match virtual_fs::list_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(dir = %self.dir.display(), "Saves not listed: {error:#}");
                return Vec::new();
            }
        };
        let mut slots: Vec<SlotInfo> = Vec::new();
        // The current files first: a slot's previous one speaks for it only
        // when the current one does not.
        for extension in [EXTENSION, PREVIOUS] {
            for entry in entries.iter().filter(|entry| !entry.is_dir) {
                let Some(slot) = entry
                    .name
                    .strip_suffix(extension)
                    .and_then(|rest| rest.strip_suffix('.'))
                    .filter(|slot| check_slot(slot).is_ok())
                else {
                    continue;
                };
                if slots.iter().any(|known| known.slot == slot) {
                    continue;
                }
                let file = self.dir.join(&entry.name);
                let read = match read_info(&file) {
                    Err(SaveError::Newer(_)) => Ok(newer_info(&file)),
                    read => read,
                };
                match read {
                    Ok(mut info) => {
                        info.slot = slot.to_owned();
                        slots.push(info);
                    }
                    Err(error) => tracing::warn!(file = %entry.name, "Save not listed: {error}"),
                }
            }
        }
        slots.sort_by(|a, b| (b.saved_at, &a.slot).cmp(&(a.saved_at, &b.slot)));
        slots
    }
}

/// A slot names a file, so only what every system takes in a file name.
pub fn check_slot(slot: &str) -> Result<(), SaveError> {
    let fine = !slot.is_empty()
        && slot.chars().count() <= MAX_SLOT_NAME
        && slot.trim() == slot
        && slot
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        && !is_reserved(slot);
    fine.then_some(())
        .ok_or_else(|| SaveError::BadSlot(slot.to_owned()))
}

/// Names Windows keeps for devices, whatever the extension.
fn is_reserved(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|device| {
            name.strip_prefix(device)
                .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// The folder name of the game `name`.
pub(crate) fn game_folder(name: &str) -> String {
    let safe: String = name
        .trim()
        .chars()
        .map(|c| match c {
            c if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') => c,
            _ => '_',
        })
        .collect();
    if safe.trim_matches(['_', ' ']).is_empty() || is_reserved(&safe) {
        "Pulsar Game".to_owned()
    } else {
        safe
    }
}

fn checksum(info: &[u8], body: &[u8]) -> u128 {
    let mut hasher = twox_hash::XxHash3_128::new();
    hasher.write(info);
    hasher.write(body);
    hasher.finish_128()
}

fn encode(info: &SlotInfo, data: &SaveData) -> Result<Vec<u8>, SaveError> {
    let codec = |error: String| SaveError::Disk(format!("the save could not be encoded: {error}"));
    let info = serde_json::to_vec(info).map_err(|e| codec(e.to_string()))?;
    let raw = serde_json::to_vec(data).map_err(|e| codec(e.to_string()))?;
    let packed = zstd::bulk::compress(&raw, 3).map_err(|e| codec(e.to_string()))?;
    let mut body = (raw.len() as u64).to_le_bytes().to_vec();
    let logs = logs_of(data);
    let version = match logs.is_empty() {
        true => FORMAT_WITHOUT_LOGS,
        false => {
            body.extend((packed.len() as u64).to_le_bytes());
            FORMAT_VERSION
        }
    };
    body.extend(packed);
    for (which, log) in logs.into_iter().enumerate() {
        write_entries(which as u32, log, &mut body).map_err(codec)?;
    }
    let mut bytes = Vec::with_capacity(HEADER + info.len() + body.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&version.to_le_bytes());
    bytes.extend_from_slice(&(info.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(body.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&checksum(&info, &body).to_le_bytes());
    bytes.extend_from_slice(&info);
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

/// Put the entries of `log`, the `which`-th, behind `body`.
fn write_entries(which: u32, log: &SavedLog, body: &mut Vec<u8>) -> Result<(), String> {
    let mut parts: Vec<Vec<Entries>> = Vec::new();
    let mut room = 0;
    log.since(&Heads::default(), &mut |entries| {
        if parts.is_empty() || entries.bytes.len() > room {
            parts.push(Vec::new());
            room = PART;
        }
        room = room.saturating_sub(entries.bytes.len());
        parts.last_mut().expect("just made").push(entries);
    });
    for part in parts {
        let raw = blocks::encode(&part)?;
        let packed = zstd::bulk::compress(&raw, 3).map_err(|error| error.to_string())?;
        for number in [which, raw.len() as u32, packed.len() as u32] {
            body.extend(number.to_le_bytes());
        }
        body.extend(packed);
    }
    Ok(())
}

/// Give the logs of `data` the entries in `parts`.
fn read_entries(data: &mut SaveData, mut parts: &[u8]) -> Result<(), String> {
    let mut logs = logs_to_fill(data);
    let mut entries: Vec<Vec<Entries>> = vec![Vec::new(); logs.len()];
    while !parts.is_empty() {
        let (head, rest) = parts.split_first_chunk::<12>().ok_or("it is cut short")?;
        let number = |n: usize| u32::from_le_bytes(head.as_chunks::<4>().0[n]) as usize;
        let (which, length, packed) = (number(0), number(1), number(2));
        let (packed, rest) = rest.split_at_checked(packed).ok_or("it is cut short")?;
        if length > MAX_PART {
            return Err("a part of it is too large".into());
        }
        let raw = zstd::bulk::decompress(packed, length).map_err(|error| error.to_string())?;
        let of_log = entries.get_mut(which).ok_or("it has entries of nothing")?;
        of_log.extend(blocks::decode(&raw)?);
        parts = rest;
    }
    let filled = logs.iter_mut().zip(entries);
    let mut filled = filled;
    filled.try_for_each(|(log, entries)| log.fill(entries))
}

struct Header {
    version: u32,
    info: usize,
    body: u64,
    checksum: u128,
}

fn header(bytes: &[u8]) -> Result<Header, SaveError> {
    let short = || SaveError::Damaged("it is cut short".into());
    let fixed: &[u8; HEADER] = bytes
        .get(..HEADER)
        .and_then(|head| head.try_into().ok())
        .ok_or_else(short)?;
    if &fixed[..8] != MAGIC {
        return Err(SaveError::Damaged("it is not a saved game".into()));
    }
    let version = u32::from_le_bytes(fixed[8..12].try_into().expect("4 bytes"));
    if version > FORMAT_VERSION {
        return Err(SaveError::Newer(version));
    }
    if version == 0 {
        return Err(SaveError::Damaged("it has no version".into()));
    }
    let info = u32::from_le_bytes(fixed[12..16].try_into().expect("4 bytes")) as usize;
    if info > MAX_INFO {
        return Err(SaveError::Damaged("its description is too long".into()));
    }
    Ok(Header {
        version,
        info,
        body: u64::from_le_bytes(fixed[16..24].try_into().expect("8 bytes")),
        checksum: u128::from_le_bytes(fixed[24..40].try_into().expect("16 bytes")),
    })
}

fn parse_info(bytes: &[u8]) -> Result<SlotInfo, SaveError> {
    serde_json::from_slice(bytes).map_err(|e| SaveError::Damaged(e.to_string()))
}

fn read_info(file: &Path) -> Result<SlotInfo, SaveError> {
    let bytes = virtual_fs::read_file_prefix(file, HEADER + MAX_INFO).map_err(disk)?;
    let header = header(&bytes)?;
    let info = bytes
        .get(HEADER..HEADER + header.info)
        .ok_or_else(|| SaveError::Damaged("it is cut short".into()))?;
    parse_info(info)
}

/// What this version can read of a newer save's description. Its layout may be
/// another one: then only that it is newer.
fn newer_info(file: &Path) -> SlotInfo {
    let read = || {
        let bytes = virtual_fs::read_file_prefix(file, HEADER + MAX_INFO).ok()?;
        let length = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
        parse_info(bytes.get(HEADER..HEADER.checked_add(length)?)?).ok()
    };
    SlotInfo {
        newer: true,
        ..read().unwrap_or_default()
    }
}

/// Whether a file called `name` is a slot's.
pub(super) fn is_save(name: &str) -> bool {
    let extension = name.split_once('.').map(|(_, extension)| extension);
    matches!(extension, Some(EXTENSION | PREVIOUS))
}

pub(super) fn read_file(file: &Path) -> Result<(SlotInfo, SaveData), SaveError> {
    let bytes = virtual_fs::read_file(file).map_err(disk)?;
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<(SlotInfo, SaveData), SaveError> {
    let damaged = |what: String| SaveError::Damaged(what);
    let header = header(bytes)?;
    let rest = &bytes[HEADER..];
    // Any number may stand there in a damaged file.
    if (header.info as u64).checked_add(header.body) != Some(rest.len() as u64) {
        return Err(damaged("it is cut short".into()));
    }
    let (info, body) = rest.split_at(header.info);
    if checksum(info, body) != header.checksum {
        return Err(damaged("its checksum does not match".into()));
    }
    let info = parse_info(info)?;
    let (length, packed) = body
        .split_first_chunk::<8>()
        .ok_or_else(|| damaged("it is cut short".into()))?;
    let length = u64::from_le_bytes(*length);
    let (packed, parts) = match header.version {
        ..FORMAT_VERSION => (packed, &[][..]),
        _ => packed
            .split_first_chunk::<8>()
            .and_then(|(packed, rest)| {
                rest.split_at_checked(u64::from_le_bytes(*packed).try_into().ok()?)
            })
            .ok_or_else(|| damaged("it is cut short".into()))?,
    };
    if length > MAX_BODY {
        return Err(damaged("it is too large".into()));
    }
    // Not the streaming decoder: it is generic, so its calls into the C
    // library would be compiled here, and in a release build that library is
    // inside a shared one that does not export it.
    let raw =
        zstd::bulk::decompress(packed, length as usize).map_err(|e| damaged(e.to_string()))?;
    let mut data = serde_json::from_slice(&raw).map_err(|e| damaged(e.to_string()))?;
    read_entries(&mut data, parts).map_err(damaged)?;
    Ok((info, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(slot: &str, saved_at: u64) -> SlotInfo {
        SlotInfo {
            slot: slot.into(),
            level: "scene/a.level".into(),
            saved_at,
            play_seconds: 12.5,
            newer: false,
        }
    }

    fn data(gone: &str) -> SaveData {
        SaveData {
            level: "scene/a.level".into(),
            destroyed: [gone.to_owned()].into(),
            ..SaveData::default()
        }
    }

    fn store() -> (tempfile::TempDir, SaveStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SaveStore::at(dir.path().join("saves"));
        (dir, store)
    }

    #[test]
    fn a_games_folder_is_where_it_always_was() {
        let folder = project_folder(Some("base".into()), "My  Own Game", "data");
        let expected = if cfg!(windows) {
            PathBuf::from("base").join("My  Own Game").join("data")
        } else if cfg!(target_os = "macos") {
            PathBuf::from("base").join("My--Own-Game")
        } else {
            PathBuf::from("base").join("myowngame")
        };
        assert_eq!(folder, Some(expected));
    }

    #[test]
    fn a_slot_round_trips_and_lists_newest_first() {
        let (_dir, store) = store();
        assert!(store.slots().is_empty(), "no folder yet");
        store.write(&info("first", 10), &data("a")).unwrap();
        store.write(&info("second", 20), &data("b")).unwrap();
        assert_eq!(store.read("first").unwrap(), (info("first", 10), data("a")));
        assert_eq!(store.slots(), vec![info("second", 20), info("first", 10)]);
        store.delete("second").unwrap();
        assert_eq!(store.slots(), vec![info("first", 10)]);
        assert!(matches!(store.read("second"), Err(SaveError::Missing(_))));
        store.delete("second").unwrap();
    }

    #[test]
    fn a_save_damaged_in_any_way_is_refused_and_not_read_as_another() {
        let (_dir, store) = store();
        store.write(&info("s", 1), &data("one")).unwrap();
        let good = std::fs::read(store.dir().join("s.save")).unwrap();
        let mut state = fuzz_seed();
        for round in 0..3000 {
            let broken = damaged(&good, &mut state);
            if broken == good {
                continue;
            }
            // The header is not sealed: a change there may leave the data as it was.
            if let Ok((_, read)) = decode(&broken) {
                assert_eq!(read, data("one"), "round {round}");
            }
        }
    }

    #[test]
    fn a_damaged_save_falls_back_to_the_one_before_it_and_never_replaces_it() {
        let (_dir, store) = store();
        store.write(&info("s", 1), &data("one")).unwrap();
        store.write(&info("s", 2), &data("two")).unwrap();
        let file = store.dir().join("s.save");
        // Every way of cutting or flipping the file is noticed.
        let good = std::fs::read(&file).unwrap();
        for broken in [
            good[..good.len() - 1].to_vec(),
            good[..HEADER + 3].to_vec(),
            Vec::new(),
            {
                let mut flipped = good.clone();
                *flipped.last_mut().unwrap() ^= 1;
                flipped
            },
            {
                let mut flipped = good.clone();
                flipped[HEADER + 2] ^= 1;
                flipped
            },
        ] {
            std::fs::write(&file, broken).unwrap();
            assert_eq!(store.read("s").unwrap().1, data("one"));
        }
        // Saving over the damaged file keeps the one that loads as the
        // previous one.
        store.write(&info("s", 3), &data("three")).unwrap();
        assert_eq!(store.read("s").unwrap().1, data("three"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(store.read("s").unwrap().1, data("one"));
        assert_eq!(store.slots(), vec![info("s", 1)]);
    }

    #[test]
    fn a_save_from_a_newer_game_is_refused_not_replaced_by_an_older_one() {
        let (_dir, store) = store();
        store.write(&info("s", 1), &data("one")).unwrap();
        store.write(&info("s", 2), &data("two")).unwrap();
        let file = store.dir().join("s.save");
        let mut bytes = std::fs::read(&file).unwrap();
        bytes[8..12].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
        std::fs::write(&file, bytes).unwrap();
        assert!(matches!(store.read("s"), Err(SaveError::Newer(_))));

        // The menu shows it for what it is, and saving does not push it out.
        let newer = SlotInfo {
            newer: true,
            ..info("s", 2)
        };
        assert_eq!(store.slots(), vec![newer.clone()]);
        let made = std::fs::read(&file).unwrap();
        for _ in 0..2 {
            let refused = store.write(&info("s", 3), &data("three"));
            assert!(matches!(refused, Err(SaveError::Newer(_))), "{refused:?}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), made);

        // Also when a crash left it as the previous file only.
        std::fs::rename(&file, store.dir().join("s.save.old")).unwrap();
        assert_eq!(store.slots(), vec![newer]);
        assert!(store.write(&info("s", 3), &data("three")).is_err());

        // A description this version cannot read still shows the slot.
        let old = store.dir().join("s.save.old");
        std::fs::write(&old, &made[..HEADER]).unwrap();
        assert!(store.slots()[0].newer);
        store.delete("s").unwrap();
        store.write(&info("s", 3), &data("three")).unwrap();
        assert_eq!(store.slots(), vec![info("s", 3)]);
    }

    /// The new save cannot be put on the disk: a folder has its name, which
    /// fails on every system. What the slot held and the save before it stay.
    #[test]
    fn a_save_that_cannot_be_written_leaves_both_that_were() {
        let (_dir, store) = store();
        store.write(&info("s", 1), &data("one")).unwrap();
        store.write(&info("s", 2), &data("two")).unwrap();
        let staged = store.dir().join("s.save.new");
        std::fs::create_dir_all(staged.join("in the way")).unwrap();
        assert!(store.write(&info("s", 3), &data("three")).is_err());
        assert_eq!(store.read("s").unwrap().1, data("two"));
        std::fs::remove_file(store.dir().join("s.save")).unwrap();
        assert_eq!(store.read("s").unwrap().1, data("one"));
    }

    /// Each field of the header, wrong by itself: the save before it is loaded,
    /// and nothing of the file is taken for a length to allocate.
    #[test]
    fn each_field_of_a_save_is_checked() {
        let (_dir, store) = store();
        store.write(&info("s", 1), &data("one")).unwrap();
        store.write(&info("s", 2), &data("two")).unwrap();
        let file = store.dir().join("s.save");
        let good = std::fs::read(&file).unwrap();
        let with = |at: usize, bytes: &[u8]| {
            let mut broken = good.clone();
            broken[at..at + bytes.len()].copy_from_slice(bytes);
            broken
        };
        // A body whose checksum is right, but that is no save.
        let sealed = |json: &[u8], length: u64| {
            let mut body = length.to_le_bytes().to_vec();
            body.extend(zstd::bulk::compress(json, 3).unwrap());
            let about = serde_json::to_vec(&info("s", 2)).unwrap();
            let mut bytes = good[..12].to_vec();
            bytes.extend((about.len() as u32).to_le_bytes());
            bytes.extend((body.len() as u64).to_le_bytes());
            bytes.extend(checksum(&about, &body).to_le_bytes());
            bytes.extend(about);
            bytes.extend(body);
            bytes
        };
        let other_schema = br#"{"level": 7}"#;
        let cases = [
            ("the mark", with(0, b"X")),
            ("no version", with(8, &0u32.to_le_bytes())),
            ("a long description", with(12, &u32::MAX.to_le_bytes())),
            ("a short description", with(12, &1u32.to_le_bytes())),
            ("a long body", with(16, &u64::MAX.to_le_bytes())),
            ("a short body", with(16, &1u64.to_le_bytes())),
            ("the checksum", with(24, &[0; 16])),
            ("more after it", [good.as_slice(), b"x"].concat()),
            ("no JSON", sealed(b"level", 5)),
            (
                "other fields",
                sealed(other_schema, other_schema.len() as u64),
            ),
            ("a body that says it is huge", sealed(b"{}", u64::MAX)),
            ("a body that says it is small", sealed(b"{}", 1)),
        ];
        for (what, broken) in cases {
            std::fs::write(&file, broken).unwrap();
            assert!(
                matches!(read_file(&file), Err(SaveError::Damaged(_))),
                "{what}: {:?}",
                read_file(&file).map(|_| ())
            );
            assert_eq!(store.read("s").unwrap().1, data("one"), "{what}");
        }
        std::fs::write(&file, sealed(b"{}", 2)).unwrap();
        assert!(read_file(&file).is_ok(), "the cases above are sealed right");
    }

    #[test]
    fn a_slot_cannot_name_a_file_elsewhere() {
        for bad in ["", " a", "a/b", "..", "a.b", "C:x", "nul", "com1", "a\\b"] {
            assert!(check_slot(bad).is_err(), "{bad:?}");
        }
        assert!(check_slot(&"x".repeat(65)).is_err());
        for good in ["quick", "Slot 1", "café", "auto-save_2", "common"] {
            assert!(check_slot(good).is_ok(), "{good:?}");
        }
        assert_eq!(game_folder("My: Game?"), "My_ Game_");
        assert_eq!(game_folder("..."), "Pulsar Game");
        assert_eq!(game_folder(""), "Pulsar Game");
    }

    /// A saved game with something in every field, as the JSON a build of format `version`
    /// writes. Written out, not made from the types: a field that is renamed would otherwise be
    /// renamed here too, and saves that players have would lose it.
    fn stored_json(version: u32) -> serde_json::Value {
        let mut data = serde_json::json!({
            "level": "scene/a.level",
            "viewed_from": [[1.0, 2.0, 3.0]],
            "destroyed": ["object_9"],
            "objects": {
                "object_1": {
                    "parent": {"Object": "object_2"},
                    "transform": {
                        "position": [1.5, -2.0, 3.25],
                        "rotation": [0.0, 90.0, 0.0],
                        "scale": [1.0, 2.0, 1.0],
                    },
                    "visible": false,
                    "components": [
                        {"class": "Health", "slot": "body", "nth": 1, "enabled": false,
                         "fields": {"current": 12.5}, "cleared": ["shield"]},
                        {"class": "Lamp", "id": "c-1", "change": "Removed"},
                        {"class": "Fire", "change": {"Added": {"heat": 3}}},
                    ],
                },
                "play_1": {
                    "parent": "None",
                    "spawned": {
                        "name": "Coin", "kind": "Folder", "class": {"class_path": "classes/Coin.class"},
                        "copy_of": "object_1", "players": true, "role": "pulsar.player_character",
                        "props": {"layer": "Night"},
                    },
                },
            },
            "scripts": {
                "script_1": {
                    "class": "Door", "class_version": 2,
                    "variables": [
                        {"id": "var-1", "name": "open", "ty": {"kind": "bool"}, "value": true},
                        {"name": "seen", "ty": {"kind": "list", "name": {"kind": "entity"}}, "value": ["object_1"]},
                    ],
                    "latent": {
                        "waits": [{
                            "until": {"Seconds": 1.5},
                            "frames": [["begin_play", 4]],
                            "registers": [[{"kind": "int"}, 7]],
                        }],
                        "timers": [{
                            "handle": 1, "key": "k", "function": "tick", "remaining": 0.5,
                            "repeat": 2.0,
                        }],
                        "last_timer": 1,
                        "event_timers": [{"id": 3, "remaining": 0.25, "interval": 1.0}],
                    },
                },
            },
            "sublevels": {"object_3": "scene/room.level"},
            "left": [{
                "level": "scene/b.level", "destroyed": ["object_5"], "objects": {}, "scripts": {},
            }],
            "players": {
                "someone": {"level": "", "destroyed": [], "objects": {}, "scripts": {}},
            },
            "spawn_serial": 4,
            "layers": {"Day": true, "Night": false, "Rain": "ready"},
            "rules": {
                "checkpoint": [0.0, 1.0, 0.0], "own_checkpoint": [2.0, 1.0, 0.0],
                "match_seconds": 61.5, "won": true, "phase": "overtime", "phase_seconds": 1.5,
            },
        });
        if version >= 2 {
            data["layers"]["Snow"] = serde_json::json!({"state": false, "unloads": 2});
            data["layers_shared"] = serde_json::json!({
                "waiting": {"Snow": {"id": 7, "state": true, "unload_after": 1}},
                "answered": [[1, 2]],
            });
            data["frames"] = serde_json::json!({"time": 600_000_000_000_i64, "poses": []});
        }
        if version >= 3 {
            let diary = serde_json::json!({
                "class": "Diary", "id": "c-2", "fields": {"pages": {"0": [[1, 900]]}},
                "log": {"name": "Crate", "heads": [[7, 2]], "digest": 19215704832038665_u64},
            });
            let components = data["objects"]["object_1"]["components"].as_array_mut();
            components.unwrap().push(diary);
        }
        data
    }

    /// The entries of the log in [`stored_json`]: what `crate::logs::diary` says of two lines.
    fn stored_entries() -> Vec<Entries> {
        let words = [2_u32, 30, 3, 31];
        vec![Entries {
            author: 7,
            first: 1,
            count: 2,
            bytes: words.into_iter().flat_map(u32::to_le_bytes).collect(),
        }]
    }

    fn stored(version: u32) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/saves/v{version}.save"))
    }

    /// Players keep their saves when a game is updated. These files stay as they are: when this
    /// fails, a saved game that somebody has no longer loads, or loads without something.
    #[test]
    fn saves_of_earlier_builds_still_load_whole() {
        for version in 1..=FORMAT_VERSION {
            let file = stored(version);
            assert!(
                file.exists(),
                "format {version} has no stored save: run the ignored test \
                 `write_the_save_of_this_version`"
            );
            let (read_info, data) = read_file(&file).unwrap();
            assert_eq!(
                read_info,
                SlotInfo {
                    slot: String::new(),
                    ..info("", 1_700_000_000)
                }
            );
            assert_eq!(super::read_info(&file).unwrap(), read_info);
            assert_eq!(
                serde_json::to_value(&data).unwrap(),
                stored_json(version),
                "format {version}"
            );
            let mut entries = Vec::new();
            for log in logs_of(&data) {
                log.since(&Heads::default(), &mut |entry| entries.push(entry));
            }
            let expected = if version >= 3 {
                stored_entries()
            } else {
                Vec::new()
            };
            assert_eq!(entries, expected, "format {version}");
        }
    }

    /// Writes the save of each format that has none. Format 1 had the same container, and spelled
    /// all that is in its save as format 2 does.
    #[test]
    #[ignore = "writes into the repository; run it after raising FORMAT_VERSION"]
    fn write_the_save_of_this_version() {
        for version in 1..=FORMAT_VERSION {
            if stored(version).exists() {
                continue;
            }
            let mut data: SaveData = serde_json::from_value(stored_json(version)).unwrap();
            for mut log in logs_to_fill(&mut data) {
                log.fill(stored_entries()).unwrap();
            }
            let mut bytes = encode(&info("", 1_700_000_000), &data).unwrap();
            bytes[8..12].copy_from_slice(&version.to_le_bytes());
            std::fs::write(stored(version), bytes).unwrap();
        }
    }

    /// `bytes` damaged in a way `state` chooses: cut short, a few bits flipped, or
    /// a run of it overwritten.
    fn damaged(bytes: &[u8], state: &mut u64) -> Vec<u8> {
        let mut next = |below: usize| {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            (*state % below.max(1) as u64) as usize
        };
        let mut bytes = bytes.to_vec();
        match next(3) {
            0 => bytes.truncate(next(bytes.len())),
            1 => {
                for _ in 0..=next(4) {
                    let at = next(bytes.len());
                    bytes[at] ^= 1 << next(8);
                }
            }
            _ => {
                let at = next(bytes.len());
                let end = (at + 1 + next(16)).min(bytes.len());
                let with = next(256) as u8;
                bytes[at..end].fill(with);
            }
        }
        bytes
    }

    /// The seed of the damage: `PULSAR_FUZZ_SEED`, printed so a failure can be run again.
    fn fuzz_seed() -> u64 {
        let seed = std::env::var("PULSAR_FUZZ_SEED")
            .ok()
            .and_then(|seed| seed.parse().ok())
            .filter(|seed| *seed != 0)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        println!("rerun with PULSAR_FUZZ_SEED={seed}");
        seed
    }
}
