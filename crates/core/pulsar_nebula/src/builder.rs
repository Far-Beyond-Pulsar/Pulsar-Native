//! Builders: the kinds of work plugins register, each turning input bytes
//! into output bytes, so that a job can run on any machine with the same
//! builder.
//!
//! A plugin submits a [`Builder`] from its root crate:
//!
//! ```ignore
//! pulsar_nebula::inventory::submit! {
//!     pulsar_nebula::Builder {
//!         origin: pulsar_plugins::origin!(),
//!         id: "plant.clade",
//!         version: 1,
//!         lane: LaneKind::Cpu,
//!         build: build_clade,
//!     }
//! }
//! ```
//!
//! A builder reads nothing but its input and the [`Resources`] its host
//! gives it (a graphics device), so that its output is the same wherever it
//! runs and can be stored under [`Builder::key`].

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

use nebula_proto::{BuilderInfo, BuilderRef, LaneKind, PluginSet, Step};
use pulsar_plugins::{Owner, owner_of};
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

inventory::collect!(Builder);

impl Builder {
    /// The builder called `id`, if one is linked or loaded.
    pub fn find(id: &str) -> Option<&'static Builder> {
        inventory::iter::<Builder>().find(|builder| builder.id == id)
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
        let mut hash = Sha256::new();
        hash.update((self.id.len() as u64).to_le_bytes());
        hash.update(self.id);
        hash.update(self.version.to_le_bytes());
        hash.update(input);
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// The builders of this machine, as the set it can offer.
pub fn installed() -> PluginSet {
    let mut builders: Vec<BuilderInfo> = inventory::iter::<Builder>()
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
    output: &mut Option<Vec<u8>>,
) -> Result<Status, String> {
    let key = store.map(|_| builder.key(input));
    if let (Some(store), Some(key)) = (store, &key)
        && let Some(found) = store.read(key)
    {
        *output = Some(found);
        return Ok(Status::Cached);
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
    *output = Some(made);
    Ok(Status::Done)
}
