//! What the plugins' bake builders share: the graphics device they run on,
//! the form of their bytes, and running a build of them here.

use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::bakers::core::BakeContext;
use crate::{Build, Resources, proto::Outcome};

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

/// Run `build` on this machine's lanes and wait for it. The error is that of
/// the first job that failed.
pub fn run(build: Build<'_>) -> Result<(), BakeError> {
    if build.is_empty() {
        return Ok(());
    }
    let report = crate::local().run(build);
    match report.outcomes.iter().find_map(|outcome| match outcome {
        Outcome::Failed(why) => Some(why.clone()),
        _ => None,
    }) {
        Some(why) => Err(BakeError(why)),
        None => Ok(()),
    }
}
