//! What who saves a level adds to the heads of its files.

use std::collections::HashSet;

use serde_json::{Map, Value};

/// What a [`Descriptor`](crate::Descriptor) says that this crate cannot work
/// out: it does not know what is in a component.
pub struct Heads<'a> {
    /// [`Descriptor::placeless`](crate::Descriptor::placeless): the topmost
    /// objects it is true of. A file is written when this is new.
    pub placeless: HashSet<String>,
    /// [`Descriptor::more`](crate::Descriptor::more) of an object, by its value
    /// in the level. It is asked only for a file that is written anyway, so
    /// what it says may follow from other files, such as assets: when only
    /// those change, or it says something it did not say before, no object is
    /// written.
    pub more: Box<dyn Fn(&Value) -> Map<String, Value> + Sync + 'a>,
}

impl Default for Heads<'_> {
    fn default() -> Self {
        Self {
            placeless: HashSet::new(),
            more: Box::new(|_| Map::new()),
        }
    }
}

/// Which version of a file `bytes` are, for a head to say what a value of it was
/// worked out from: the same on every machine.
pub fn stamp_of(bytes: &[u8]) -> String {
    let hash = crate::hash_of(bytes);
    hash[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}
