//! What the plugins' bake builders share: the graphics device they run on,
//! the form of their bytes, and running bakes, split across a cluster's
//! graphics cards where there are several.

use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::bakers::core::BakeContext;
use crate::proto::wire::Requirements;
use crate::proto::{BuildId, Outcome};
use crate::{Build, Builder, BuilderJob, Input, Resources, ResultStore};

/// Why a bake did not run.
#[derive(Debug, thiserror::Error)]
#[error("bake failed: {0}")]
pub struct BakeError(pub String);

/// The builder inputs and outputs of bakes, as bytes.
const FORMAT: bincode::config::Configuration = bincode::config::standard();

pub fn encode(value: &impl Serialize) -> Result<Vec<u8>, String> {
    bincode::serde::encode_to_vec(value, FORMAT).map_err(|e| e.to_string())
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    bincode::serde::decode_from_slice(bytes, FORMAT)
        .map(|(value, _)| value)
        .map_err(|e| e.to_string())
}

/// What a host that bakes on `device` lends the bake builders.
pub fn resources(device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>) -> Resources {
    Resources::default()
        .with(device.clone())
        .with(queue.clone())
}

/// The bakers' context on the device the host lent ([`resources`]).
pub fn context(resources: &Resources) -> Result<BakeContext, String> {
    let device = resources.get::<Arc<wgpu::Device>>();
    let queue = resources.get::<Arc<wgpu::Queue>>();
    let (Some(device), Some(queue)) = (device, queue) else {
        return Err("no graphics device to bake on".to_owned());
    };
    let adapter = device.adapter_info();
    Ok(BakeContext::from_wgpu(
        device.clone(),
        queue.clone(),
        adapter.name,
        adapter.vendor,
        device.limits(),
    ))
}

/// The most pieces one bake is cut into. Each piece carries the whole scene.
const MOST_PIECES: u32 = 32;
/// The cards taken to exist in a cluster that does not list them.
#[cfg(feature = "cluster")]
const UNLISTED_CARDS: u32 = 8;

/// The graphics cards a bake can be split across.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cards {
    count: u32,
    /// What the jobs of the pieces require of their machines.
    requirements: Requirements,
}

impl Cards {
    /// One card: nothing is split. This machine's bakes run on the renderer's
    /// own device.
    pub fn one() -> Self {
        Self {
            count: 1,
            requirements: Requirements::default(),
        }
    }

    /// What the jobs of the pieces require of their machines.
    pub fn requirements(&self) -> &Requirements {
        &self.requirements
    }

    /// `count` cards that meet `requirements`.
    pub fn new(count: u32, requirements: Requirements) -> Self {
        Self {
            count,
            requirements,
        }
    }

    /// Into how many pieces to cut a bake of `items` independent parts: one
    /// when there is one card, else two a card, so that a fast card takes
    /// more.
    pub fn pieces(&self, items: u32) -> u32 {
        if self.count <= 1 {
            1
        } else {
            (self.count.saturating_mul(2))
                .min(MOST_PIECES)
                .min(items)
                .max(1)
        }
    }

    /// The cards of the cluster that builds run on, or [`Self::one`] without
    /// one. With `one_kind`, only the cards of the kind the cluster has most
    /// of, which the pieces then require: for bakes whose pieces meet, where
    /// two kinds of card would show a seam.
    ///
    /// It asks the cluster, so it blocks the calling thread.
    pub fn available(one_kind: bool) -> Self {
        #[cfg(feature = "cluster")]
        if let Some(config) = crate::cluster_config() {
            match crate::cluster::Monitor::connect(config).and_then(|monitor| monitor.status()) {
                Ok(status) => return Self::of(&status, one_kind),
                Err(why) => tracing::warn!("the cluster's cards are unknown: {why}"),
            }
        }
        let _ = one_kind;
        Self::one()
    }

    /// The cards `status` lists.
    #[cfg(feature = "cluster")]
    fn of(status: &crate::proto::wire::ClusterStatus, one_kind: bool) -> Self {
        // A cluster of cells lists no agents, so no kind can be picked there.
        if !status.cells.is_empty() {
            return if one_kind {
                Self::one()
            } else {
                Self::new(UNLISTED_CARDS, Requirements::default())
            };
        }
        let mut kinds = std::collections::BTreeMap::<&str, u32>::new();
        for agent in status.agents.iter().filter(|a| a.alive && !a.paused) {
            for gpu in &agent.gpus {
                *kinds.entry(&gpu.name).or_default() += 1;
            }
        }
        if !one_kind {
            return Self::new(kinds.values().sum(), Requirements::default());
        }
        // The last by name among equals, so that the choice does not change
        // from one bake to the next.
        match kinds.into_iter().max_by_key(|(_, count)| *count) {
            Some((name, count)) => Self::new(
                count,
                Requirements {
                    gpu: Some(name.to_owned()),
                    ..Requirements::default()
                },
            ),
            None => Self::one(),
        }
    }
}

/// How a bake is cut into pieces.
pub struct Split<'a> {
    /// The builder of the pieces and the input of each, made when its job
    /// starts.
    pub piece: &'static Builder,
    pub inputs: Vec<Input<'a>>,
    /// The builder that puts the pieces' outputs together, into what
    /// [`Bake::whole`] would have made of [`Bake::input`].
    pub merge: &'static Builder,
    pub merge_input: Vec<u8>,
    /// What the pieces require of their machines ([`Cards::requirements`]).
    pub requirements: Requirements,
}

/// Cuts a bake into pieces, if it is to be run ([`Bake::split`]).
pub type Splitter<'a> = Box<dyn FnOnce() -> Split<'a> + 'a>;

/// One bake.
pub struct Bake<'a> {
    /// What a person sees.
    pub title: String,
    /// The builder that does all of it in one job, and its input. The output
    /// is stored under their key, however the bake ran.
    pub whole: &'static Builder,
    pub input: Vec<u8>,
    pub store: Option<&'a dyn ResultStore>,
    /// Asked only when the output is not stored, since it may have to ask
    /// the cluster what it has. `None`, or fewer than two pieces: one job.
    pub split: Option<Splitter<'a>>,
}

/// Run `bakes` as one build and wait for it: the output of each, in order. A
/// bake cut into pieces runs as those and a job that merges them; one whose
/// pieces fail runs again whole. The error is that of the
/// first whole bake that failed.
pub fn bake(bakes: Vec<Bake<'_>>, resources: &Resources) -> Result<Vec<Vec<u8>>, BakeError> {
    let mut outputs: Vec<Option<Vec<u8>>> = bakes.iter().map(|_| None).collect();
    // What to run again whole, should the pieces fail.
    let mut again = Vec::new();
    let mut whole = Vec::new();
    let mut split = Vec::new();
    for (bake, output) in bakes.into_iter().zip(&mut outputs) {
        let Bake {
            title,
            whole: builder,
            input,
            store,
            split: pieces,
        } = bake;
        let key = store.map(|_| builder.key(&input));
        let stored = match (store, &key) {
            (Some(store), Some(key)) => store.read(key).is_some(),
            _ => false,
        };
        let pieces = pieces
            .filter(|_| !stored)
            .map(|pieces| pieces())
            .filter(|pieces| pieces.inputs.len() > 1);
        match pieces {
            Some(pieces) => split.push((title, builder, input, store.zip(key), pieces, output)),
            None => whole.push((title, builder, input, store, output)),
        }
    }

    let mut merged: Vec<Option<Vec<u8>>> = split.iter().map(|_| None).collect();
    let mut made: Vec<Vec<Option<Vec<u8>>>> = split
        .iter()
        .map(|(.., pieces, _)| pieces.inputs.iter().map(|_| None).collect())
        .collect();
    let mut build = Build::new(BuildId::new());
    for (title, builder, input, store, output) in whole {
        add_whole(&mut build, title, builder, input, store, resources, output)?;
    }
    for (((title, builder, input, store, pieces, output), merged), made) in
        split.into_iter().zip(&mut merged).zip(&mut made)
    {
        let count = made.len();
        let mut needs = Vec::with_capacity(count);
        for (n, (input, made)) in pieces.inputs.into_iter().zip(made).enumerate() {
            let job = build
                .builder_job(
                    BuilderJob {
                        title: format!("{title} ({}/{count})", n + 1),
                        builder: pieces.piece,
                        input,
                        store: None,
                        resources: resources.clone(),
                        output: made,
                    },
                    &[],
                )
                .map_err(|e| BakeError(e.to_string()))?;
            build.require(job, pieces.requirements.clone());
            needs.push(job);
        }
        build
            .builder_job(
                BuilderJob {
                    title: format!("{title} (merge)"),
                    builder: pieces.merge,
                    input: pieces.merge_input.into(),
                    store: None,
                    resources: resources.clone(),
                    output: merged,
                },
                &needs,
            )
            .map_err(|e| BakeError(e.to_string()))?;
        again.push((title, builder, input, store, output));
    }
    let failure = run(build);

    let mut retry = Build::new(BuildId::new());
    for ((title, builder, input, store, output), merged) in again.into_iter().zip(merged) {
        match merged {
            Some(bytes) => {
                if let Some((store, key)) = store
                    && let Err(e) = store.write(&key, &bytes)
                {
                    tracing::warn!("`{title}` was not stored: {e}");
                }
                *output = Some(bytes);
            }
            None => {
                tracing::warn!(
                    "`{title}` failed in pieces ({}); baking it whole",
                    failure.as_deref().unwrap_or("no reason given")
                );
                let store = store.map(|(store, _)| store);
                add_whole(&mut retry, title, builder, input, store, resources, output)?;
            }
        }
    }
    let failure = run(retry).or(failure);

    outputs
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| BakeError(failure.unwrap_or_else(|| "a bake made nothing".to_owned())))
}

fn add_whole<'a>(
    build: &mut Build<'a>,
    title: String,
    builder: &'static Builder,
    input: Vec<u8>,
    store: Option<&'a dyn ResultStore>,
    resources: &Resources,
    output: &'a mut Option<Vec<u8>>,
) -> Result<(), BakeError> {
    build
        .builder_job(
            BuilderJob {
                title,
                builder,
                input: input.into(),
                store,
                resources: resources.clone(),
                output,
            },
            &[],
        )
        .map(drop)
        .map_err(|e| BakeError(e.to_string()))
}

/// [`crate::run`] `build` and wait for it: why its first failed job failed.
fn run(build: Build<'_>) -> Option<String> {
    if build.is_empty() {
        return None;
    }
    crate::run(build)
        .outcomes
        .into_iter()
        .find_map(|outcome| match outcome {
            Outcome::Failed(why) => Some(why),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_card_leaves_a_bake_whole_and_several_cut_it() {
        assert_eq!(Cards::one().pieces(100), 1);
        let three = Cards::new(3, Requirements::default());
        assert_eq!(three.pieces(100), 6);
        assert_eq!(three.pieces(4), 4);
        assert_eq!(three.pieces(0), 1);
        let many = Cards::new(1000, Requirements::default());
        assert_eq!(many.pieces(1 << 20), MOST_PIECES);
    }

    #[cfg(feature = "cluster")]
    #[test]
    fn the_cards_of_one_kind_are_the_most_numerous() {
        use crate::proto::wire::{AgentStatus, ClusterStatus, Gpu};

        let agent = |name: &str, cards: &[&str], alive: bool| AgentStatus {
            name: name.into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            cpu_lanes: 1,
            gpus: cards
                .iter()
                .map(|card| Gpu {
                    name: (*card).into(),
                    video_memory_bytes: 1,
                })
                .collect(),
            memory_bytes: 1,
            free_memory_bytes: 1,
            running: 0,
            ready_set: 0,
            sync_error: None,
            refused: Vec::new(),
            paused: false,
            alive,
        };
        let status = ClusterStatus {
            agents: vec![
                agent("a", &["big", "big"], true),
                agent("b", &["small"], true),
                agent("c", &["big"], true),
                agent("gone", &["small", "small", "small"], false),
            ],
            ..ClusterStatus::default()
        };
        let one_kind = Cards::of(&status, true);
        assert_eq!(one_kind.count, 3);
        assert_eq!(one_kind.requirements.gpu.as_deref(), Some("big"));
        let any = Cards::of(&status, false);
        assert_eq!((any.count, any.requirements.gpu), (4, None));
    }
}
