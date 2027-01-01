//! One builder job at a time, for whoever makes one thing from one input: a
//! cook of an asset, a hierarchy, an atlas.

use serde::Serialize;
use serde::de::DeserializeOwned;

use nebula_proto::{BuildId, Outcome};

use crate::{Build, Builder, BuilderJob, Input, Resources};

/// The form builder inputs and outputs have as bytes.
const FORMAT: bincode::config::Configuration = bincode::config::standard();

pub fn encode(value: &impl Serialize) -> Result<Vec<u8>, String> {
    bincode::serde::encode_to_vec(value, FORMAT).map_err(|e| e.to_string())
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    bincode::serde::decode_from_slice(bytes, FORMAT)
        .map(|(value, _)| value)
        .map_err(|e| e.to_string())
}

/// Run `builder` on `input` as a build of one job, here or on the cluster, and
/// wait for its output. `resources` reach the builder when it runs in this
/// process. `cancelled` is asked while it runs elsewhere; a job running here
/// hears of it only through `resources`.
///
/// It blocks the calling thread, so a job must not call it.
pub fn run_job(
    builder: &'static Builder,
    title: impl Into<String>,
    input: Vec<u8>,
    resources: Resources,
    cancelled: Option<&(dyn Fn() -> bool + Sync)>,
) -> Result<Vec<u8>, String> {
    let title = title.into();
    let mut output = None;
    let mut build = Build::new(BuildId::new()).label(title.clone());
    if let Some(cancelled) = cancelled {
        build.cancel_when(cancelled);
    }
    build
        .builder_job(
            BuilderJob {
                title: title.clone(),
                builder,
                input: Input::from(input),
                store: None,
                resources,
                output: &mut output,
            },
            &[],
        )
        .map_err(|e| e.to_string())?;
    let report = crate::run(build);
    output.ok_or_else(|| {
        report
            .outcomes
            .into_iter()
            .find_map(|outcome| match outcome {
                Outcome::Failed(why) => Some(why),
                _ => None,
            })
            .unwrap_or_else(|| format!("`{title}` did not run"))
    })
}

/// [`run_job`] of a builder whose input is an `I` and output an `O`, as
/// [`encode`] writes them, that needs nothing of its host.
pub fn call<I: Serialize, O: DeserializeOwned>(
    builder: &'static Builder,
    title: impl Into<String>,
    input: &I,
) -> Result<O, String> {
    let output = run_job(builder, title, encode(input)?, Resources::default(), None)?;
    decode(&output)
}
