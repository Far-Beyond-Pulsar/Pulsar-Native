//! The runtimes' video memory: freeing what a closed or lost viewport held,
//! and saying in the log where the rest is.

use crate::clock::Instant;
use std::collections::HashMap;
use std::sync::{Arc, TryLockError};
use std::time::Duration;

use super::{AnyRenderer, RenderRuntimes};
use crate::services::vram::{self, VramSnapshot};

/// How often the log says where video memory is.
const REPORT_EVERY: Duration = Duration::from_secs(30);
/// How many owners a report names.
const OWNERS: usize = 10;

/// Free `renderer`'s GPU resources. `false`: it is busy; try again.
pub(super) fn free(renderer: &AnyRenderer) -> bool {
    match renderer.try_lock() {
        Ok(mut held) => {
            // On a dead device, freeing may panic.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                held.release_gpu_resources();
            }));
            drop(held);
            renderer.clear_poison();
            true
        }
        Err(TryLockError::Poisoned(_)) => {
            renderer.clear_poison();
            false
        }
        Err(TryLockError::WouldBlock) => false,
    }
}

/// When the next report is due, and whether one has been asked for sooner.
#[derive(Default)]
pub(super) struct Reporting {
    last: Option<Instant>,
    soon: bool,
}

impl Reporting {
    pub fn ask(&mut self) {
        self.soon = true;
    }

    /// Whether a pool grew a few seconds ago and what it left is not counted
    /// yet (the report counts it, on a task: asked for once a second).
    fn checking_pools(&self, now: Instant) -> bool {
        super::replaced_pools::check_due(now)
            && self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1))
    }

    fn due(&mut self, now: Instant) -> bool {
        let due = self.soon
            || self.checking_pools(now)
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= REPORT_EVERY);
        if due {
            self.last = Some(now);
            self.soon = false;
        }
        due
    }
}

impl RenderRuntimes {
    /// Free the renderers of destroyed runtimes. Whoever else still holds one
    /// keeps it, without its GPU resources: a view that outlives its tab must
    /// not keep gigabytes with it.
    pub(super) fn free_retired(&self, reporting: &mut Reporting) {
        let mut retired = self.retired.lock();
        if retired.is_empty() {
            return;
        }
        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let _drawing = self.drawing();
        retired.retain(|renderer| {
            // Another runtime may draw the same renderer.
            if runtimes
                .iter()
                .any(|runtime| Arc::ptr_eq(&runtime.renderer, renderer))
            {
                return false;
            }
            if !free(renderer) {
                return true;
            }
            tracing::info!(
                "Freed a destroyed runtime's renderer ({} other reference(s) to it remain)",
                Arc::strong_count(renderer) - 1
            );
            reporting.ask();
            false
        });
    }

    /// Log where video memory is, when due. Walking the allocations takes a
    /// while, so a pooled task does it.
    pub(super) fn report_memory(&self, reporting: &mut Reporting, now: Instant) {
        if !reporting.due(now) {
            return;
        }
        let runtimes: Vec<String> = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|runtime| {
                let label = runtime
                    .description
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .label
                    .clone();
                format!("{label} ({})", runtime.state().label())
            })
            .collect();
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "GPU memory report",
                "render",
                editor_task_queue::TaskDuration::Short,
            ),
            move |_| {
                let renderers = crate::services::gpu_renderer::GpuRenderer::alive();
                let snapshot = vram::snapshot(false);
                tracing::info!(
                    "{} | {}",
                    describe(&snapshot, renderers, &runtimes),
                    crate::services::memory_peaks::read().line()
                );
                super::replaced_pools::check(&snapshot.devices, Instant::now());
                Ok::<(), String>(())
            },
        );
    }
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1u32 << 30)
}

/// One line: totals, how many renderers exist, the runtimes, and the owners
/// holding the most (an owner is the first two steps of its path).
fn describe(snapshot: &VramSnapshot, renderers: usize, runtimes: &[String]) -> String {
    let mut owners: HashMap<String, u64> = HashMap::new();
    for allocation in snapshot
        .devices
        .iter()
        .flat_map(|device| &device.blocks)
        .flat_map(|block| &block.allocations)
    {
        let owner = allocation.owner.as_deref().unwrap_or("no owner");
        let short: Vec<&str> = owner.split('/').take(2).collect();
        *owners.entry(short.join("/")).or_default() += allocation.size;
    }
    let mut owners: Vec<(String, u64)> = owners.into_iter().collect();
    owners.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let owners: Vec<String> = owners
        .iter()
        .take(OWNERS)
        .map(|(owner, bytes)| format!("{owner} {:.2}", gb(*bytes)))
        .collect();
    format!(
        "GPU memory: {:.2} GB allocated, {:.2} GB reserved on {} live device(s) | {renderers} \
         renderer(s) exist | runtimes: {} | largest owners (GB): {}",
        gb(snapshot.allocated()),
        gb(snapshot.reserved()),
        snapshot.devices.len(),
        if runtimes.is_empty() {
            "none".to_owned()
        } else {
            runtimes.join(", ")
        },
        owners.join(", "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::vram::{VramAllocation, VramBlock, VramDevice};

    fn allocation(owner: Option<&str>, size: u64) -> VramAllocation {
        VramAllocation {
            owner: owner.map(str::to_owned),
            name: "a".into(),
            offset: 0,
            size,
        }
    }

    #[test]
    fn a_report_adds_up_owners_and_names_the_largest_first() {
        const GB: u64 = 1 << 30;
        let snapshot = VramSnapshot {
            devices: vec![VramDevice {
                index: 0,
                allocated: 6 * GB,
                reserved: 8 * GB,
                blocks: vec![VramBlock {
                    size: 8 * GB,
                    allocations: vec![
                        allocation(Some("Helio/GI/probes"), GB),
                        allocation(None, GB / 2),
                        allocation(Some("SceneDB"), 2 * GB),
                        allocation(Some("Helio/GI/rays"), 2 * GB),
                    ],
                }],
            }],
            ..Default::default()
        };
        let line = describe(&snapshot, 3, &["Level viewport (Running)".into()]);
        assert!(
            line.contains("6.00 GB allocated, 8.00 GB reserved"),
            "{line}"
        );
        assert!(line.contains("3 renderer(s) exist"), "{line}");
        assert!(
            line.contains("Helio/GI 3.00, SceneDB 2.00, no owner 0.50"),
            "{line}"
        );
    }
}
