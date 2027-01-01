//! What a save consists of, for whoever wonders why it is large or what is
//! missing in it.

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

use super::format::{ComponentState, SaveData, SpawnedKind};
use super::logs::logs_of;
use super::store::SlotInfo;

/// Most problems that are kept of one save or load.
const MAX_PROBLEMS: usize = 100;

/// Add `problem` to `problems`, which stays short whatever goes wrong.
pub(crate) fn note(problems: &mut Vec<String>, problem: String) {
    if problems.len() < MAX_PROBLEMS {
        problems.push(problem);
    } else if problems.len() == MAX_PROBLEMS {
        problems.push("and more".into());
    }
}

/// Records of one kind, with what their JSON takes before it is compressed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Share {
    pub name: String,
    pub count: usize,
    pub bytes: u64,
}

/// See [`SaveStore::report`](super::SaveStore::report).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaveReport {
    pub info: SlotInfo,
    /// Size of the file.
    pub file_bytes: u64,
    /// Size of what is in it, before it is compressed.
    pub data_bytes: u64,
    /// Objects of the level, of a class, spawned in play, and scripts by
    /// class: the largest first. The components of an object count with it.
    pub families: Vec<Share>,
    /// Component classes, the largest first: a part of the families' bytes.
    pub components: Vec<Share>,
    /// The places it speaks of: the level played, its sublevels, those left
    /// earlier and the players of other machines. `count` is that of the
    /// objects and scripts.
    pub regions: Vec<Share>,
    /// Objects of the levels that are gone.
    pub destroyed: usize,
    /// What could not be saved, and why.
    pub not_saved: Vec<String>,
}

fn size(value: &impl Serialize) -> u64 {
    serde_json::to_vec(value).map_or(0, |json| json.len() as u64)
}

/// Of its log too, which is not in the JSON.
fn size_of(component: &ComponentState) -> u64 {
    size(component) + component.log.as_ref().map_or(0, |log| log.bytes())
}

#[derive(Default)]
struct Shares(BTreeMap<String, (usize, u64)>);

impl Shares {
    fn add(&mut self, name: String, bytes: u64) {
        let share = self.0.entry(name).or_default();
        *share = (share.0 + 1, share.1 + bytes);
    }

    fn largest_first(self) -> Vec<Share> {
        let shares = self.0.into_iter();
        let mut shares: Vec<Share> = shares
            .map(|(name, (count, bytes))| Share { name, count, bytes })
            .collect();
        shares.sort_by(|a, b| (b.bytes, &a.name).cmp(&(a.bytes, &b.name)));
        shares
    }
}

#[derive(Default)]
struct Counter {
    families: Shares,
    components: Shares,
    regions: Shares,
    destroyed: usize,
    not_saved: Vec<String>,
}

impl Counter {
    fn read(&mut self, save: &SaveData, place: &str) {
        // The display whose sublevel `id` is of, the innermost one.
        let place_of = |id: &str| {
            let displays = id.match_indices('/').map(|(end, _)| &id[..end]);
            let mut shown = displays.filter_map(|display| save.sublevels.get(display));
            shown.next_back().map_or_else(
                || place.to_owned(),
                |level| format!("{place}, in it {level}"),
            )
        };
        for (id, state) in &save.objects {
            let logs = state.components.iter().filter_map(|it| it.log.as_ref());
            let bytes = size(state) + logs.map(|log| log.bytes()).sum::<u64>();
            let family = match &state.spawned {
                None => "objects of the level".to_owned(),
                Some(spawned) => match (&spawned.class, spawned.kind) {
                    (Some(class), _) => format!("spawned {}", class_name(class)),
                    (None, SpawnedKind::Empty) => "spawned objects".to_owned(),
                    (None, SpawnedKind::Folder) => "spawned folders".to_owned(),
                    (None, SpawnedKind::Camera) => "spawned cameras".to_owned(),
                },
            };
            self.families.add(family, bytes);
            for component in &state.components {
                let class = component.key.class.clone();
                self.components.add(class, size_of(component));
            }
            self.regions.add(place_of(id), bytes);
        }
        for (id, state) in &save.scripts {
            let bytes = size(state);
            self.families
                .add(format!("scripts of {}", state.class), bytes);
            self.regions.add(place_of(id), bytes);
        }
        self.destroyed += save.destroyed.len();
        for problem in &save.not_saved {
            note(&mut self.not_saved, problem.clone());
        }
        for left in &save.left {
            self.read(left, &format!("{} (left)", left.level));
        }
        for (number, player) in save.players.values().enumerate() {
            self.read(player, &format!("{place}, player {}", number + 1));
        }
    }
}

/// How the save names the class of a spawned object.
fn class_name(class: &serde_json::Value) -> String {
    let text = |key| class.get(key).and_then(|name| name.as_str());
    let name = ["class_name", "class_path", "class"]
        .into_iter()
        .find_map(text);
    name.filter(|name| !name.is_empty())
        .unwrap_or("of a class")
        .to_owned()
}

impl SaveReport {
    pub(super) fn of(info: SlotInfo, data: &SaveData, file_bytes: u64) -> Self {
        let mut counter = Counter::default();
        counter.read(data, &data.level);
        Self {
            info,
            file_bytes,
            data_bytes: size(data) + logs_of(data).iter().map(|log| log.bytes()).sum::<u64>(),
            families: counter.families.largest_first(),
            components: counter.components.largest_first(),
            regions: counter.regions.largest_first(),
            destroyed: counter.destroyed,
            not_saved: counter.not_saved,
        }
    }
}

struct Bytes(u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kib = self.0 as f64 / 1024.0;
        match kib {
            ..1.0 => write!(f, "{} B", self.0),
            ..1024.0 => write!(f, "{kib:.1} KiB"),
            _ => write!(f, "{:.1} MiB", kib / 1024.0),
        }
    }
}

impl fmt::Display for SaveReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (file, data) = (Bytes(self.file_bytes), Bytes(self.data_bytes));
        writeln!(f, "Save \"{}\" of {}", self.info.slot, self.info.level)?;
        writeln!(f, "{file} on disk, {data} before it is compressed")?;
        let parts = [
            ("What it holds", &self.families),
            ("Components", &self.components),
            ("Places", &self.regions),
        ];
        for (title, shares) in parts {
            if !shares.is_empty() {
                writeln!(f, "{title}:")?;
            }
            for Share { name, count, bytes } in shares {
                writeln!(f, "  {count} x {name}: {}", Bytes(*bytes))?;
            }
        }
        writeln!(f, "Objects that are gone: {}", self.destroyed)?;
        write!(f, "Not saved: {}", self.not_saved.len())?;
        for problem in &self.not_saved {
            write!(f, "\n  {problem}")?;
        }
        Ok(())
    }
}
