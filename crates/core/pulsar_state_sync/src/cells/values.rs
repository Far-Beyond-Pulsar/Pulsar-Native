//! What objects say of themselves besides their lanes: values of any size
//! that change now and then (health, a name, whether a door is open).
//!
//! A [`ValueSet`] holds the values that travel together: those of the objects
//! of one segment, those every player gets, or those only one player may see.
//! It remembers at which version each value last changed, so what a player
//! needs is what changed after the version it acknowledged. No old value is
//! kept, and one that changed five times while datagrams were lost is sent
//! once, as it is now.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use super::HISTORY;
use crate::wire::{put_varint, DecodeError, Reader};

/// Versions this far back still get a block of their own; who is further
/// behind gets everything.
const AGES: u32 = HISTORY - 1;

/// Who gets a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Audience {
    /// Players in range of the object.
    Near,
    /// Every player, wherever they are.
    Everyone,
    /// This player alone.
    Player(u32),
}

/// A value of an object that changed.
#[derive(Clone, Debug)]
pub struct Value {
    pub object: u32,
    /// Which of the object's values it is.
    pub field: u16,
    pub to: Audience,
    pub bytes: Arc<[u8]>,
}

/// A block's bytes in its buffer.
#[derive(Clone, Copy, Default)]
struct Span {
    from: u32,
    to: u32,
}

/// The blocks of one version, each made once whoever asks for it, by the age
/// of the version it builds on. Age 0 builds on nothing.
#[derive(Default)]
pub(super) struct Blocks {
    asked: AtomicU32,
    made: u32,
    bytes: Vec<u8>,
    spans: [Span; HISTORY as usize],
}

impl Blocks {
    pub fn clear(&mut self) {
        self.made = 0;
        self.bytes.clear();
    }

    pub fn ask(&self, age: u32) {
        let bit = 1 << age;
        if self.asked.load(Ordering::Relaxed) & bit == 0 {
            self.asked.fetch_or(bit, Ordering::Relaxed);
        }
    }

    /// Empty when there is nothing to say.
    pub fn get(&self, age: u32) -> &[u8] {
        let span = self.spans[age as usize];
        &self.bytes[span.from as usize..span.to as usize]
    }

    /// `make` appends the block of each age asked for and not made yet.
    pub fn make(&mut self, mut make: impl FnMut(u32, &mut Vec<u8>)) {
        let asked = std::mem::take(self.asked.get_mut()) & !self.made;
        for age in (0..HISTORY).filter(|age| asked >> age & 1 == 1) {
            let from = self.bytes.len() as u32;
            make(age, &mut self.bytes);
            let to = self.bytes.len() as u32;
            self.spans[age as usize] = Span { from, to };
        }
        self.made |= asked;
    }
}

struct Entry {
    object: u32,
    field: u16,
    /// The set's version when it last changed.
    changed: u32,
    bytes: Arc<[u8]>,
}

/// Values that travel together.
#[derive(Default)]
pub(super) struct ValueSet {
    /// Rises by one in every tick in which a value changed.
    pub version: u32,
    /// Whether it rose in this tick.
    risen: bool,
    entries: Vec<Entry>,
    pub blocks: Blocks,
}

impl ValueSet {
    pub fn set(&mut self, object: u32, field: u16, bytes: Arc<[u8]>) {
        if !self.risen {
            self.risen = true;
            self.version += 1;
            self.blocks.clear();
        }
        let changed = self.version;
        let entry = Entry {
            object,
            field,
            changed,
            bytes,
        };
        let key = |entry: &Entry| (entry.object, entry.field);
        match self.entries.binary_search_by_key(&(object, field), key) {
            Ok(at) => self.entries[at] = entry,
            Err(at) => self.entries.insert(at, entry),
        }
    }

    /// Nobody is told: who had the values forgets them with the object.
    pub fn remove(&mut self, object: u32, field: Option<u16>) {
        self.entries
            .retain(|e| e.object != object || field.is_some_and(|field| field != e.field));
        self.blocks.clear();
    }

    /// The tick is over: the next change is a new version.
    pub fn settle(&mut self) {
        self.risen = false;
    }

    /// The version `acked` as an age, 0 when everything has to be said.
    pub fn age(&self, acked: u32) -> u32 {
        match self.version.wrapping_sub(acked) {
            age if acked != 0 && age <= AGES => age,
            _ => 0,
        }
    }

    pub fn encode(&mut self) {
        let Self {
            version,
            entries,
            blocks,
            ..
        } = self;
        blocks.make(|age, out| {
            let base = if age == 0 { 0 } else { *version - age };
            for entry in entries.iter().filter(|entry| entry.changed > base) {
                put_varint(out, u64::from(entry.object));
                put_varint(out, u64::from(entry.field));
                put_varint(out, entry.bytes.len() as u64);
                out.extend_from_slice(&entry.bytes);
            }
        });
    }
}

/// Read a block of values: `each(object, field, bytes)`.
pub(super) fn read_values(
    block: &[u8],
    mut each: impl FnMut(u32, u16, &[u8]),
) -> Result<(), DecodeError> {
    let mut from = Reader::new(block);
    while !from.is_done() {
        let object = u32::try_from(from.varint()?).map_err(|_| DecodeError::Invalid)?;
        let field = u16::try_from(from.varint()?).map_err(|_| DecodeError::Invalid)?;
        let length = usize::try_from(from.varint()?).map_err(|_| DecodeError::TooLong)?;
        each(object, field, from.take(length)?);
    }
    Ok(())
}

/// Cut a block of values into parts of at most `most` bytes, except that a
/// value longer than that is a part of its own.
pub(super) fn split_values(block: &[u8], most: usize, mut part: impl FnMut(&[u8])) {
    let mut from = Reader::new(block);
    let (mut start, mut end) = (0, 0);
    while !from.is_done() {
        let mut skip = || {
            from.varint()?;
            from.varint()?;
            let length = from.varint()?;
            from.take(length as usize).map(drop)
        };
        // The block was made here, so it reads to its end.
        if skip().is_err() {
            return;
        }
        let next = block.len() - from.rest().len();
        if next - start > most && end > start {
            part(&block[start..end]);
            start = end;
        }
        end = next;
    }
    if end > start {
        part(&block[start..end]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(set: &mut ValueSet, acked: u32) -> Vec<(u32, u16, Vec<u8>)> {
        let age = set.age(acked);
        set.blocks.ask(age);
        set.encode();
        let mut read = Vec::new();
        read_values(set.blocks.get(age), |object, field, bytes| {
            read.push((object, field, bytes.to_vec()));
        })
        .expect("a block that was made here");
        read
    }

    #[test]
    fn a_block_holds_what_changed_since_and_only_as_it_is_now() {
        let mut set = ValueSet::default();
        set.set(7, 0, [1].into());
        set.set(7, 1, [2].into());
        set.set(9, 0, [3].into());
        set.settle();
        assert_eq!(set.version, 1);
        for new in [4, 5, 6] {
            set.set(7, 1, [new].into());
            set.settle();
        }
        assert_eq!(set.version, 4);
        assert_eq!(block(&mut set, 1), [(7, 1, vec![6])]);
        let all = [(7, 0, vec![1]), (7, 1, vec![6]), (9, 0, vec![3])];
        assert_eq!(block(&mut set, 0), all);
        set.remove(7, None);
        assert_eq!(block(&mut set, 0), all[2..]);
        // Who is far behind is told everything.
        for new in 0..100 {
            set.set(9, 0, [new].into());
            set.settle();
        }
        assert_eq!(set.age(3), 0);
    }

    #[test]
    fn a_long_block_is_cut_between_values() {
        let mut set = ValueSet::default();
        for field in 0..5 {
            set.set(1, field, vec![field as u8; 40].into());
        }
        set.set(1, 9, vec![9; 500].into());
        set.blocks.ask(0);
        set.encode();
        let (mut parts, mut fields) = (Vec::new(), Vec::new());
        split_values(set.blocks.get(0), 100, |part| {
            parts.push(part.len());
            read_values(part, |_, field, _| fields.push(field)).expect("whole values");
        });
        assert_eq!(fields, [0, 1, 2, 3, 4, 9]);
        assert_eq!(parts.len(), 4);
        assert!(parts[..3].iter().all(|&length| length <= 100));
    }

    #[test]
    fn a_cut_off_block_is_refused() {
        assert_eq!(
            read_values(&[1, 0, 5, 1], |_, _, _| panic!("there is no value")),
            Err(DecodeError::Short)
        );
    }
}
