//! Level sessions inside the project session: who holds each open level, and
//! the mailbox its shared-editing wires talk through.
//!
//! A level's authority is whoever opened it first; it moves to another holder
//! when that one closes it. A holder who may edit goes before one who may only
//! look. The session host keeps the table ([`Table`]) and forwards level
//! frames; it need not have the level open.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use collab::Lane;
use parking_lot::Mutex;

use crate::net::Cmd;

/// Most frames waiting for a level's net thread; past it the oldest go (a
/// session that cannot keep up resyncs from the authority instead of growing).
const MAX_QUEUED: usize = 4096;

#[derive(Default)]
struct Mailbox {
    frames: VecDeque<(u32, Vec<u8>)>,
    left: Vec<u32>,
    closed: bool,
}

/// One holder's end of one generation of a level session.
pub struct LevelPort {
    channel: u16,
    generation: u32,
    mailbox: Mutex<Mailbox>,
    commands: Sender<Cmd>,
}

impl LevelPort {
    pub(crate) fn new(channel: u16, generation: u32, commands: Sender<Cmd>) -> Arc<Self> {
        Arc::new(Self {
            channel,
            generation,
            mailbox: Mutex::default(),
            commands,
        })
    }

    /// Send to participant `to` (a member sends to the authority).
    pub fn send(&self, to: u32, lane: Lane, bytes: &[u8]) {
        let cmd = Cmd::LevelSend {
            channel: self.channel,
            generation: self.generation,
            to,
            lane,
            bytes: bytes.to_vec(),
        };
        let _ = self.commands.send(cmd);
    }

    /// What arrived: `(source participant, bytes)`.
    pub fn take_frames(&self) -> Vec<(u32, Vec<u8>)> {
        self.mailbox.lock().frames.drain(..).collect()
    }

    /// Participants who no longer hold the level.
    pub fn take_left(&self) -> Vec<u32> {
        std::mem::take(&mut self.mailbox.lock().left)
    }

    /// This generation is over (the authority moved, or the session ended).
    pub fn is_closed(&self) -> bool {
        self.mailbox.lock().closed
    }

    pub(crate) fn push(&self, from: u32, bytes: Vec<u8>) {
        let mut mailbox = self.mailbox.lock();
        if mailbox.frames.len() >= MAX_QUEUED {
            mailbox.frames.pop_front();
        }
        mailbox.frames.push_back((from, bytes));
    }

    pub(crate) fn left(&self, who: u32) {
        self.mailbox.lock().left.push(who);
    }

    pub(crate) fn close(&self) {
        self.mailbox.lock().closed = true;
    }
}

/// What a holder of a level should be doing now.
#[derive(Clone)]
pub struct LevelRole {
    pub generation: u32,
    pub me: u32,
    pub authority: u32,
    pub name: String,
    /// `0x00RRGGBB`.
    pub color: u32,
    pub port: Arc<LevelPort>,
}

/// This process's view of a level it has open.
#[derive(Default)]
pub(crate) struct Held {
    pub refs: u32,
    pub channel: u16,
    pub generation: u32,
    pub authority: u32,
    pub members: Vec<u32>,
    pub port: Option<Arc<LevelPort>>,
}

impl Held {
    pub fn close(&mut self) {
        if let Some(port) = self.port.take() {
            port.close();
        }
    }
}

pub(crate) struct Entry {
    pub channel: u16,
    pub generation: u32,
    pub authority: u32,
    pub members: BTreeSet<u32>,
}

impl Entry {
    /// Move the authority from a holder who may only look to one who may edit,
    /// if there is one. True when it moved.
    fn prefer_editor(&mut self, view_only: &BTreeSet<u32>) -> bool {
        if !view_only.contains(&self.authority) {
            return false;
        }
        let Some(&editor) = self.members.iter().find(|m| !view_only.contains(m)) else {
            return false;
        };
        self.authority = editor;
        self.generation += 1;
        true
    }
}

/// The host's table of open levels.
#[derive(Default)]
pub(crate) struct Table {
    pub levels: HashMap<String, Entry>,
    next_channel: u16,
    /// Participants who may only look.
    pub view_only: BTreeSet<u32>,
}

impl Table {
    /// `who` opened `path`. True when anything changed.
    pub fn open(&mut self, path: &str, who: u32) -> bool {
        let entry = match self.levels.get_mut(path) {
            Some(entry) => entry,
            None => {
                self.next_channel = self.next_channel.wrapping_add(1);
                let channel = self.next_channel;
                self.levels.entry(path.to_string()).or_insert(Entry {
                    channel,
                    generation: 1,
                    authority: who,
                    members: BTreeSet::new(),
                })
            }
        };
        let added = entry.members.insert(who);
        entry.prefer_editor(&self.view_only);
        added
    }

    /// `who` may only look, or may edit again. The levels whose authority moved.
    pub fn set_view_only(&mut self, who: u32, view_only: bool) -> Vec<String> {
        if view_only {
            self.view_only.insert(who);
        } else {
            self.view_only.remove(&who);
        }
        self.levels
            .iter_mut()
            .filter(|(_, e)| e.members.contains(&who))
            .filter_map(|(p, e)| e.prefer_editor(&self.view_only).then(|| p.clone()))
            .collect()
    }

    /// `who` closed `path`. True when others still hold it and need telling.
    pub fn close(&mut self, path: &str, who: u32) -> bool {
        let Some(entry) = self.levels.get_mut(path) else {
            return false;
        };
        if !entry.members.remove(&who) {
            return false;
        }
        let Some(&first) = entry.members.first() else {
            self.levels.remove(path);
            return false;
        };
        if entry.authority == who {
            entry.authority = first;
            entry.generation += 1;
            // Straight on to a holder who may edit: one move, not two.
            if let Some(&editor) = entry.members.iter().find(|m| !self.view_only.contains(m)) {
                entry.authority = editor;
            }
        }
        true
    }

    /// The levels `who` holds.
    pub fn held_by(&self, who: u32) -> Vec<String> {
        self.levels
            .iter()
            .filter(|(_, e)| e.members.contains(&who))
            .map(|(p, _)| p.clone())
            .collect()
    }

    pub fn by_channel(&self, channel: u16) -> Option<&Entry> {
        self.levels.values().find(|e| e.channel == channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_holder_who_may_edit_goes_before_one_who_may_only_look() {
        let mut table = Table::default();
        table.set_view_only(1, true);
        table.set_view_only(2, true);
        table.open("a", 1);
        table.open("a", 2);
        let held = |table: &Table| (table.levels["a"].authority, table.levels["a"].generation);
        assert_eq!(held(&table), (1, 1), "only viewers: one of them holds it");
        table.open("a", 3);
        assert_eq!(held(&table), (3, 2), "an editor joined");
        table.open("a", 4);
        assert_eq!(held(&table), (3, 2), "and keeps it");

        assert_eq!(table.set_view_only(3, true), ["a"]);
        assert_eq!(held(&table), (4, 3), "it may only look now");
        assert!(
            table.set_view_only(4, true).is_empty(),
            "nobody else may edit"
        );
        assert_eq!(held(&table), (4, 3));
        assert_eq!(table.set_view_only(2, false), ["a"]);
        assert_eq!(held(&table), (2, 4));

        table.set_view_only(4, false);
        assert!(table.close("a", 2));
        assert_eq!(held(&table), (4, 5), "past the viewers that are left");
    }

    #[test]
    fn the_first_opener_holds_a_level_until_it_closes_it() {
        let mut table = Table::default();
        assert!(table.open("a", 2));
        assert!(table.open("a", 0));
        assert!(!table.open("a", 0), "opening twice changes nothing");
        let e = &table.levels["a"];
        assert_eq!((e.authority, e.generation), (2, 1));
        assert!(table.close("a", 2));
        let e = &table.levels["a"];
        assert_eq!((e.authority, e.generation), (0, 2), "the role moved");
        assert!(!table.close("a", 0));
        assert!(table.levels.is_empty());
        table.open("a", 1);
        table.open("b", 1);
        assert_ne!(table.levels["a"].channel, table.levels["b"].channel);
    }
}
