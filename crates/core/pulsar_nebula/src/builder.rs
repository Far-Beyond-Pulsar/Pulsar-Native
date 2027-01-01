//! Builders: the kinds of work plugins register, each turning input bytes
//! into output bytes, so that a job can run on any machine with the same
//! builder.
//!
//! A plugin adds a [`Builder`] from its root crate's `build`, so that it also
//! reaches a host that loads the plugin as a library:
//!
//! ```ignore
//! p.add(pulsar_nebula::Builder {
//!     origin: p.origin(),
//!     id: "plant.clade",
//!     version: 1,
//!     lane: LaneKind::Cpu,
//!     build: build_clade,
//! });
//! ```
//!
//! An engine crate submits one with [`crate::inventory::submit!`].
//!
//! A builder reads nothing but its input, the outputs of the jobs it needs
//! ([`JobContext::needed`]) and the [`Resources`] its host gives it (a graphics device), so that its output is the same wherever it
//! runs and can be stored under [`Builder::key`].

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

use nebula_proto::{BuilderInfo, BuilderRef, LaneKind, PluginSet, Step};
use pulsar_plugins::{Contribution, Owner, owner_of, registered};
use sha2::{Digest, Sha256};

use crate::{JobContext, Status};

/// What a host lends the builders it runs: things that are not part of a
/// job's input and differ between machines, such as a graphics device.
#[derive(Clone, Default)]
pub struct Resources {
    by_type: HashMap<TypeId, Arc<dyn Any + Send + Sync>>,
}

impl Resources {
    pub fn with<T: Any + Send + Sync>(mut self, resource: T) -> Self {
        self.by_type.insert(TypeId::of::<T>(), Arc::new(resource));
        self
    }

    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.by_type.get(&TypeId::of::<T>())?.downcast_ref()
    }
}

/// Runs one job of a builder.
pub type BuildFn = fn(&JobContext<'_>, &Resources, &[u8]) -> Result<Vec<u8>, String>;

/// Bump when [`Builder`], [`BuildFn`], [`JobContext`] or [`Resources`] change in
/// a way a plugin library built before cannot follow. It is part of a builder
/// host's version.
pub const BUILDER_ABI: u32 = 1;

/// A kind of work, registered by the plugin that knows how to do it.
pub struct Builder {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Unique among all builders ("plant.clade").
    pub id: &'static str,
    /// Change it whenever the same input may give a different output.
    pub version: u32,
    pub lane: LaneKind,
    pub build: BuildFn,
}

impl Contribution for Builder {
    const CATEGORY: &'static str = "nebula.builder";
    const VERSION: u32 = BUILDER_ABI;

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_owned()
    }
}

pulsar_plugins::registration!(Builder);

impl Builder {
    /// The builder called `id`, if one is linked or loaded.
    pub fn find(id: &str) -> Option<&'static Builder> {
        registered::<Builder>().find(|builder| builder.id == id)
    }

    pub fn reference(&self) -> BuilderRef {
        BuilderRef {
            id: self.id.to_owned(),
            version: self.version,
        }
    }

    /// The name of the output this builder makes of `input`: the same for the
    /// same builder, version and input on every machine.
    pub fn key(&self, input: &[u8]) -> String {
        self.key_with(input, &[])
    }

    /// [`Self::key`] of a job that also reads the outputs of the jobs it needs.
    pub fn key_with(&self, input: &[u8], needed: &[Arc<Vec<u8>>]) -> String {
        let mut hash = Sha256::new();
        hash.update((self.id.len() as u64).to_le_bytes());
        hash.update(self.id);
        hash.update(self.version.to_le_bytes());
        if !needed.is_empty() {
            hash.update((input.len() as u64).to_le_bytes());
        }
        hash.update(input);
        for bytes in needed {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes.as_slice());
        }
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// The builders of this machine, as the set it can offer.
pub fn installed() -> PluginSet {
    describe(registered::<Builder>())
}

/// `builders` as a set, each named by the plugin that registered it.
pub fn describe(builders: impl Iterator<Item = &'static Builder>) -> PluginSet {
    let mut builders: Vec<BuilderInfo> = builders
        .map(|builder| BuilderInfo {
            builder: builder.reference(),
            plugin: match owner_of(builder.origin) {
                Owner::Plugin(plugin) => plugin.id.to_string(),
                Owner::Engine(_) | Owner::Unknown(_) => builder.origin.to_owned(),
            },
            lane: builder.lane,
        })
        .collect();
    builders.sort_by(|a, b| a.builder.cmp(&b.builder));
    PluginSet {
        number: 0,
        builders,
    }
}

/// Where outputs are kept, by [`Builder::key`]. Whoever provides one bounds
/// its size.
pub trait ResultStore: Send + Sync {
    fn read(&self, key: &str) -> Option<Vec<u8>>;
    fn write(&self, key: &str, output: &[u8]) -> std::io::Result<()>;
}

/// The work of one builder job: answer from `store`, or build and keep.
pub(crate) fn run(
    builder: &Builder,
    context: &JobContext<'_>,
    resources: &Resources,
    store: Option<&dyn ResultStore>,
    input: &[u8],
) -> Result<(Status, Vec<u8>), String> {
    let key = store.map(|_| builder.key_with(input, context.needed()));
    if let (Some(store), Some(key)) = (store, &key)
        && let Some(found) = store.read(key)
    {
        return Ok((Status::Cached, found));
    }
    context.step(Step::Run);
    let made = (builder.build)(context, resources, input)?;
    if let (Some(store), Some(key)) = (store, &key) {
        context.step(Step::Upload);
        // The output stands whether or not it could be kept.
        if let Err(why) = store.write(key, &made) {
            context.log(format!("the output was not stored: {why}"));
        }
    }
    Ok((Status::Done, made))
}
