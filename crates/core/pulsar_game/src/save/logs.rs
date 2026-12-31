//! What a component keeps that grows without end, apart from the rest of it:
//! a save has the component without its entries, says how many there are and
//! what they come to, and has the entries themselves beside it, so a kept
//! world writes down only those that are new
//! (`pulsar_class::replication::SavedLogRegistration`).
//!
//! In a store the entries are in blocks with keys of their own
//! ([`super::keep`]), in a saved game in the same file behind the rest
//! ([`super::store`]). Loading puts them back into the component before it
//! comes into the world ([`super::restore`]).

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use pulsar_class::replication::{saved_log, Entries, Heads, SavedLogRegistration};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::format::{ComponentChange, ComponentKey, ComponentState, SaveData};

pub(crate) type Component = Arc<dyn Any + Send + Sync>;

/// The entries of one component of a save.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(from = "Said", into = "Said")]
pub struct SavedLog {
    /// The object's name, for who reads that something is wrong with it.
    name: String,
    heads: Arc<Heads>,
    digest: u64,
    source: Source,
}

/// Where the entries are.
#[derive(Clone, Default)]
enum Source {
    /// Not read yet.
    #[default]
    Nowhere,
    /// In the component they were saved from.
    Component(&'static SavedLogRegistration, Component),
    /// Read from a save.
    Read(Arc<Vec<Entries>>),
}

/// What the save says of them.
#[derive(Serialize, Deserialize)]
struct Said {
    #[serde(default)]
    name: String,
    /// Each author, and how many entries.
    heads: Vec<(u32, u32)>,
    digest: u64,
}

impl From<Said> for SavedLog {
    fn from(said: Said) -> Self {
        Self {
            name: said.name,
            heads: Arc::new(said.heads.into_iter().collect()),
            digest: said.digest,
            source: Source::Nowhere,
        }
    }
}

impl From<SavedLog> for Said {
    fn from(log: SavedLog) -> Self {
        Self {
            heads: log.heads.iter().collect(),
            digest: log.digest,
            name: log.name,
        }
    }
}

/// The same entries, wherever they are.
impl PartialEq for SavedLog {
    fn eq(&self, other: &Self) -> bool {
        self.digest == other.digest && self.heads == other.heads
    }
}

impl fmt::Debug for SavedLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedLog")
            .field("name", &self.name)
            .field("heads", &self.heads)
            .field("digest", &self.digest)
            .finish_non_exhaustive()
    }
}

/// A component's log, and the component without it. `None`: there are no
/// entries, or its class does not save them apart.
pub(crate) fn split(class: &str, value: &Component) -> Option<(SavedLog, Component)> {
    let kind = saved_log(class)?;
    let any: &dyn Any = &**value;
    let heads = (kind.heads)(any);
    if heads.is_empty() {
        return None;
    }
    let rest = (kind.rest)(any)?;
    let log = SavedLog {
        name: String::new(),
        heads,
        digest: (kind.digest)(any),
        source: Source::Component(kind, Arc::clone(value)),
    };
    Some((log, rest.into()))
}

impl SavedLog {
    pub(crate) fn of_object(self, name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..self
        }
    }

    pub(crate) fn heads(&self) -> &Heads {
        &self.heads
    }

    pub(crate) fn digest(&self) -> u64 {
        self.digest
    }

    /// Hand `say` what one with `from` lacks, in pieces; the first of an author
    /// may have some that it does not lack.
    pub(crate) fn since(&self, from: &Heads, say: &mut dyn FnMut(Entries)) {
        match &self.source {
            Source::Nowhere => {}
            Source::Component(kind, value) => (kind.since)(&**value, from, say),
            Source::Read(all) => {
                let new = all.iter().filter(|it| it.last() > from.of(it.author));
                new.cloned().for_each(say);
            }
        }
    }

    /// What its entries take before they are compressed.
    pub(super) fn bytes(&self) -> u64 {
        let mut bytes = 0;
        self.since(&Heads::default(), &mut |entries| {
            bytes += entries.bytes.len() as u64;
        });
        bytes
    }

    fn all(&self) -> Arc<Vec<Entries>> {
        if let Source::Read(all) = &self.source {
            return Arc::clone(all);
        }
        let mut all = Vec::new();
        self.since(&Heads::default(), &mut |entries| all.push(entries));
        Arc::new(all)
    }

    /// `all` were read, in any order.
    fn fill(&mut self, mut all: Vec<Entries>) -> Result<(), String> {
        all.sort_by_key(|entries| (entries.author, entries.first));
        let mut heads = Heads::default();
        for entries in &all {
            if heads.take(entries).is_none() {
                return Err(format!(
                    "entries of {:08x} before the {}. are missing",
                    entries.author, entries.first
                ));
            }
        }
        if heads != *self.heads {
            return Err(format!(
                "it should have {} entries, of {} authors, and there are {}, of {}",
                total(&self.heads),
                self.heads.iter().count(),
                total(&heads),
                heads.iter().count(),
            ));
        }
        self.source = Source::Read(Arc::new(all));
        Ok(())
    }

    /// Put the entries into `rest`, a component of `class` without any. An
    /// error if it does not come to what was saved.
    pub(crate) fn join(&self, class: &str, rest: &mut dyn Any) -> Result<(), String> {
        let kind = saved_log(class).ok_or("nothing here can read its entries")?;
        (kind.join)(rest, &self.all())?;
        if (kind.heads)(rest) != self.heads || (kind.digest)(rest) != self.digest {
            return Err(NOT_THE_SAME.into());
        }
        Ok(())
    }

    /// `error`, with whose log it is of.
    pub(crate) fn blame(&self, object: &str, class: &str, error: &str) -> String {
        let name = match self.name.as_str() {
            "" => object,
            name => name,
        };
        format!("the {class} of the object '{name}' ({object}): {error}")
    }
}

fn total(heads: &Heads) -> u64 {
    heads.iter().map(|(_, count)| u64::from(count)).sum()
}

/// Every log of `save` and of the levels left before it, always in the same
/// order.
pub(super) fn logs_of(save: &SaveData) -> Vec<&SavedLog> {
    let objects = save.objects.values();
    let logs = objects.flat_map(|object| object.components.iter().filter_map(|it| it.log.as_ref()));
    logs.chain(save.left.iter().flat_map(logs_of)).collect()
}

/// A log of a save that was read, to put the entries in.
pub(super) struct ToFill<'s> {
    pub object: &'s str,
    pub key: &'s ComponentKey,
    /// The component's data, as far as the save has it.
    data: Data<'s>,
    pub log: &'s mut SavedLog,
}

enum Data<'s> {
    Whole(&'s Value),
    Fields(&'s serde_json::Map<String, Value>),
}

impl ToFill<'_> {
    /// `all` were read, in any order: they are the ones the save speaks of and
    /// come to what it says, or an error says of which object they do not.
    pub(super) fn fill(&mut self, all: Vec<Entries>) -> Result<(), String> {
        let class = self.key.class.as_str();
        let filled = self.log.fill(all).and_then(|()| {
            let kind = saved_log(class).ok_or("nothing here can read its entries")?;
            let rest = match self.data {
                Data::Whole(data) => data.get(kind.field),
                Data::Fields(fields) => fields.get(kind.field),
            };
            let rest = rest.ok_or("what they were written after is missing")?;
            if let Data::Whole(data) = self.data {
                // Else there would be nothing to put them in.
                pulsar_world_registry::decode_world_component_value(class, data)
                    .ok_or("nothing here knows its class")??;
            }
            match (kind.check)(rest, &self.log.all())? == self.log.digest {
                true => Ok(()),
                false => Err(NOT_THE_SAME.to_owned()),
            }
        });
        filled.map_err(|error| self.log.blame(self.object, class, &error))
    }
}

const NOT_THE_SAME: &str = "its entries do not come to what they were when it was saved";

/// [`logs_of`], to put the entries in.
pub(super) fn logs_to_fill(save: &mut SaveData) -> Vec<ToFill<'_>> {
    let objects = save.objects.iter_mut();
    let mut logs: Vec<_> = objects
        .flat_map(|(id, object)| {
            let components = object.components.iter_mut();
            components.filter_map(move |it| {
                let ComponentState {
                    key,
                    change,
                    fields,
                    log,
                    ..
                } = it;
                Some(ToFill {
                    object: id,
                    key,
                    data: match change {
                        Some(ComponentChange::Added(data)) => Data::Whole(data),
                        _ => Data::Fields(fields),
                    },
                    log: log.as_mut()?,
                })
            })
        })
        .collect();
    logs.extend(save.left.iter_mut().flat_map(logs_to_fill));
    logs
}
