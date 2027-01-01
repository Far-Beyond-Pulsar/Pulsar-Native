//! The editor's findings collectors: they read signals the engine already
//! keeps (task stalls, plugin problems, the texture detail bias, the asset
//! cache, the device settings) and publish them to the Problems panel (`pulsar_findings`), and
//! they run every enabled plugin's `FindingSource`. Renderers publish their
//! own findings (`engine_backend::services::renderer_findings`).
//!
//! Everything runs on a worker: each collector reads process-wide state that
//! is safe from any thread and never waits on the frame.

mod crash;
pub(in crate::app) use crash::NEW_ISSUE_URL;
mod device;
mod editor;
mod performance;
mod project;
mod project_watch;

use std::collections::BTreeSet;
use std::time::Duration;

use gpui::Context;

/// How often the collectors run.
const TICK: Duration = Duration::from_secs(1);
/// The device settings rarely change: every few ticks.
const DEVICE_EVERY: u32 = 5;

/// Run the collectors for the app's lifetime.
pub(crate) fn watch<T: 'static>(cx: &mut Context<T>) {
    cx.spawn(async move |_, cx| {
        let mut performance = performance::Performance::default();
        let mut plugin_sources = BTreeSet::new();
        let mut tick = 0u32;
        let mut project_watch = project_watch::ProjectWatch::new();
        loop {
            let run_device = tick.is_multiple_of(DEVICE_EVERY);
            let run_project = project_watch.due();
            tick = tick.wrapping_add(1);
            let previous = std::mem::take(&mut plugin_sources);
            let (next_performance, next_sources) = cx
                .background_executor()
                .spawn(async move {
                    pulsar_findings::publish(editor::SOURCE, editor::collect());
                    pulsar_findings::publish(crash::SOURCE, crash::collect());
                    let findings = performance.collect();
                    pulsar_findings::publish(performance::SOURCE, findings);
                    if run_device {
                        pulsar_findings::publish(device::SOURCE, device::collect());
                    }
                    if run_project {
                        pulsar_findings::publish(project::SOURCE, project::collect());
                        pulsar_findings::publish(project::SETTINGS, project::settings());
                        pulsar_findings::publish(project::PACKAGES, project::packages());
                    }
                    let sources = pulsar_findings::collect_registered(&previous);
                    (performance, sources)
                })
                .await;
            performance = next_performance;
            plugin_sources = next_sources;
            cx.background_executor().timer(TICK).await;
        }
    })
    .detach();
}
