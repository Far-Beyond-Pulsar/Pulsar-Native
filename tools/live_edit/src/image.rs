//! The files a running program is made of, and where everything in them is now.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What a name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Function,
    Data,
    ThreadLocal,
}

/// Something of the program, at its place in memory. For a thread local, the
/// address is that of its first value in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thing {
    pub address: u64,
    /// Zero when the file does not say.
    pub size: u64,
    pub what: What,
}

/// The program or one of its libraries.
#[derive(Debug)]
pub struct Image {
    pub path: PathBuf,
    pub start: u64,
    pub end: u64,
    /// What tells its thread locals from another image's: on Linux the number the
    /// system loader gave them.
    pub thread_locals: u64,
    /// Everything with a name. A name can stand for a copy in each unit.
    pub things: HashMap<String, Vec<Thing>>,
    /// The file, by which more is found out about it.
    #[cfg(windows)]
    pub linked: Option<crate::coff::Linked>,
    /// The functions that cannot be called by what their source says: see
    /// [`Library::agreed`](crate::library::Library::agreed).
    pub agreed: HashSet<String>,
    /// Where what a patch brought in place of something is.
    moved: HashMap<String, Thing>,
    /// How many different names each address has.
    names: HashMap<u64, u32>,
}

impl Image {
    pub fn new(path: &Path, start: u64, end: u64) -> Self {
        Self {
            path: path.to_owned(),
            start,
            end,
            thread_locals: 0,
            things: HashMap::new(),
            #[cfg(windows)]
            linked: None,
            agreed: HashSet::new(),
            moved: HashMap::new(),
            names: HashMap::new(),
        }
    }

    pub fn add(&mut self, name: &str, thing: Thing) {
        let name = crate::library::plain_name(name);
        let things = self.things.entry(name.to_owned()).or_default();
        if !things.iter().any(|known| known.address == thing.address) {
            things.push(thing);
            *self.names.entry(thing.address).or_default() += 1;
        }
    }

    /// Say how big `name` is, which the file does not.
    #[cfg(windows)]
    pub fn has_size(&mut self, name: &str, size: u64) {
        for thing in self.things.get_mut(name).into_iter().flatten() {
            thing.size = size;
        }
    }

    /// Whether something with another name is at the same place: the linker put
    /// functions that do the same together.
    pub fn is_shared(&self, address: u64) -> bool {
        self.names.get(&address).is_some_and(|names| *names > 1)
    }

    /// What code compiled now has to use for `name`.
    pub fn get(&self, name: &str) -> Option<Thing> {
        let moved = self.moved.get(name).copied();
        moved.or_else(|| self.things.get(name)?.first().copied())
    }

    /// The functions a call of `name` can go to.
    pub fn entries(&self, name: &str) -> Vec<Thing> {
        match self.moved.get(name) {
            Some(thing) => vec![*thing],
            None => self.things.get(name).cloned().unwrap_or_default(),
        }
    }

    /// Say where a patch put its version of `name`.
    pub fn moved(&mut self, name: String, thing: Thing) {
        self.moved.insert(name, thing);
    }

    pub fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or(self.path.as_os_str());
        name.to_string_lossy().into_owned()
    }
}
