//! SceneDB's pools that grew: letting go of the old buffers, and telling when
//! something kept one.
//!
//! A pool that grows makes a new buffer and drops the old one, whose memory
//! goes with its last reference. Every bind group kept in a
//! `helio_core::gpu_cache` type lets go at once ([`replaced`]). One kept any
//! other way does not, and each such holder can keep another generation of a
//! pool that reaches gigabytes. A few seconds after a growth the pools' live
//! buffers are counted in the allocator report ([`check`]): more of a label
//! than there are pools of it is a finding.
//!
//! wgpu does not say who refers to a buffer, so the finding names the pool and
//! what is kept, not the holder.

use crate::clock::Instant;
use crate::services::vram::VramDevice;
use pulsar_findings::{Category, Finding, Severity};
use pulsar_scenedb::gpu::VramUse;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// How long after the last growth the count is taken: the GPU is done with the
/// old buffer, and a load that grows a pool in steps has paused.
const SETTLE: Duration = Duration::from_secs(5);
/// Less than this kept is not worth telling of.
const WORTH_TELLING: u64 = 16 << 20;
/// The panel's name for the finding.
const SOURCE: &str = "Scene pools";

/// When a pool last grew, until that growth was checked.
static GREW: Mutex<Option<Instant>> = Mutex::new(None);

fn grew() -> std::sync::MutexGuard<'static, Option<Instant>> {
    GREW.lock().unwrap_or_else(|e| e.into_inner())
}

/// A SceneDB buffer was replaced (`pulsar_scenedb::gpu::on_buffer_replaced`).
pub(super) fn replaced(old: &wgpu::Buffer) {
    helio_core::gpu_cache::release_replaced_buffer(old);
    if old.size() >= WORTH_TELLING {
        *grew() = Some(Instant::now());
    }
}

/// Whether a growth waits for its check, and has settled.
pub(super) fn check_due(now: Instant) -> bool {
    grew().is_some_and(|at| now.saturating_duration_since(at) >= SETTLE)
}

/// Counts what `devices` hold of each pool and publishes the finding, or
/// withdraws it. While a pool is still growing the count says nothing.
pub(super) fn check(devices: &[VramDevice], now: Instant) {
    {
        let mut grew = grew();
        match *grew {
            Some(at) if now.saturating_duration_since(at) < SETTLE => return,
            _ => *grew = None,
        }
    }
    let kept = kept(devices, &pulsar_scenedb::gpu::vram_use());
    for pool in &kept {
        tracing::warn!(
            "{}: {} old buffer(s) ({} MiB) are still held after it grew",
            pool.label,
            pool.buffers,
            pool.bytes >> 20
        );
    }
    pulsar_findings::publish(SOURCE, kept.iter().map(finding).collect());
}

/// Old buffers of one pool that are still allocated.
#[derive(Debug, PartialEq, Eq)]
struct Kept {
    label: String,
    buffers: usize,
    bytes: u64,
}

/// What `devices` hold under each pool's label past the buffer of each of
/// `pools`.
fn kept(devices: &[VramDevice], pools: &[VramUse]) -> Vec<Kept> {
    // By label: the pools there are and their bytes.
    let mut live: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for pool in pools {
        let entry = live.entry(&pool.label).or_default();
        entry.0 += 1;
        entry.1 += pool.capacity_bytes;
    }
    let mut held: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for allocation in devices
        .iter()
        .flat_map(|device| &device.blocks)
        .flat_map(|block| &block.allocations)
    {
        if live.contains_key(allocation.name.as_str()) {
            let entry = held.entry(&allocation.name).or_default();
            entry.0 += 1;
            entry.1 += allocation.size;
        }
    }
    held.into_iter()
        .filter_map(|(label, (buffers, bytes))| {
            let (pools, pool_bytes) = live[label];
            let kept = Kept {
                label: label.to_owned(),
                buffers: buffers.saturating_sub(pools),
                bytes: bytes.saturating_sub(pool_bytes),
            };
            (kept.buffers > 0 && kept.bytes >= WORTH_TELLING).then_some(kept)
        })
        .collect()
}

fn finding(kept: &Kept) -> Finding {
    Finding::new(
        format!("old-buffers:{}", kept.label),
        Category::Performance,
        Severity::Warning,
        "Video memory is held by old buffers of a pool that grew",
    )
    .detail(format!(
        "{} grew while the level loaded, and {} of its earlier buffers are still allocated: a \
         renderer or plugin keeps a bind group or a copy of the buffer from before. They stay \
         until the level closes. In a plugin, keep bind groups over scene buffers in \
         helio_core::gpu_cache::BindGroupSlot or GpuCache, which let go of a replaced buffer.",
        kept.label, kept.buffers
    ))
    .subject(SOURCE)
    .metric(format!("{} MiB", kept.bytes >> 20))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::vram::{VramAllocation, VramBlock};

    const MB: u64 = 1 << 20;

    #[test]
    fn old_generations_of_a_pool_are_counted_and_other_buffers_are_not() {
        let allocation = |name: &str, size| VramAllocation {
            owner: Some("SceneDB".into()),
            name: name.into(),
            offset: 0,
            size,
        };
        let device = VramDevice {
            blocks: vec![VramBlock {
                size: 4096 * MB,
                allocations: vec![
                    allocation("vertices", 100 * MB),
                    allocation("vertices", 200 * MB),
                    allocation("vertices", 400 * MB),
                    allocation("indices", 50 * MB),
                    // Two scenes' own pools of one label.
                    allocation("rows", 30 * MB),
                    allocation("rows", 30 * MB),
                    // Kept, but small.
                    allocation("small", MB),
                    allocation("small", 2 * MB),
                    allocation("texture", 70 * MB),
                    allocation("texture", 70 * MB),
                ],
            }],
            ..Default::default()
        };
        let pool = |label: &str, capacity_bytes| VramUse {
            label: label.into(),
            capacity_bytes,
            used_bytes: 0,
        };
        let pools = [
            pool("vertices", 400 * MB),
            pool("indices", 50 * MB),
            pool("rows", 30 * MB),
            pool("rows", 30 * MB),
            pool("small", 2 * MB),
        ];
        assert_eq!(
            kept(&[device], &pools),
            [Kept {
                label: "vertices".into(),
                buffers: 2,
                bytes: 300 * MB
            }]
        );
    }
}
