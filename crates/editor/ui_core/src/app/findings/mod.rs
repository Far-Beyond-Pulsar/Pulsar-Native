//! The editor's findings collectors: they read signals the engine already
//! keeps (task stalls, plugin problems, the texture detail bias, the asset
//! cache, the device settings) and publish them to the Problems panel (`pulsar_findings`), and
//! they run every enabled plugin's `FindingSource`. Renderers publish their
//! own findings (`engine_backend::services::renderer_findings`).
//!
//! Each collector waits for the announcements of what it reads ([`wake`]) and
//! runs on a worker: it reads process-wide state that is safe from any thread
//! and never waits on the frame. Only what nothing can announce is read again
//! after a time: a failed task growing old, SceneDB's counters
//! ([`performance`]), what another process allows ([`project`]) and what a
//! registered source asks for (`FindingSource::recheck`).

mod crash;
pub(in crate::app) use crash::NEW_ISSUE_URL;
mod device;
mod editor;
mod performance;
mod project;
mod wake;

use std::collections::BTreeSet;
use std::time::Duration;

use gpui::Context;
use wake::{follow, Signals};

/// How long the changes of one burst are collected before they are read.
const BURST: Duration = Duration::from_millis(250);
/// The same for the task list, which busy work changes all the time.
const TASKS_BURST: Duration = Duration::from_secs(1);
/// The same for the project's files, which a checkout or a build changes by
/// the thousand, and whose readers read the whole plugin catalog.
const PROJECT_BURST: Duration = Duration::from_secs(1);

/// Signals that stay as they were first made.
fn fixed(make: fn() -> Signals) -> impl FnMut(Option<Signals>) -> Signals {
    move |held| held.unwrap_or_else(make)
}

fn task_signals() -> Signals {
    let signals = Signals::new();
    let wake = signals.waker();
    signals.on(editor_task_queue::subscribe_status_changes(wake))
}

fn crash_signals() -> Signals {
    let signals = Signals::new();
    let wake = signals.waker();
    signals.on(engine_fs::crash_reports::subscribe_changes(wake))
}

fn device_signals() -> Signals {
    Signals::new().on_project().on_settings()
}

fn streaming_signals() -> Signals {
    let signals = Signals::new().on_project().on_settings();
    let wake = signals.waker();
    signals.on(helio_textures::texture_detail::subscribe_changes(wake))
}

fn plugins_signals() -> Signals {
    let signals = Signals::new()
        .on_project()
        .on_plugin_set()
        .on_project_files();
    let (manager, statuses, trust) = (signals.waker(), signals.waker(), signals.waker());
    signals
        .on(plugin_manager::subscribe_published(manager))
        .on(pulsar_project::local_plugins::editor::subscribe_changes(
            statuses,
        ))
        .on(pulsar_project_trust::subscribe_changes(trust))
}

fn settings_file_signals() -> Signals {
    Signals::new().on_project().on_project_files()
}

fn package_signals() -> Signals {
    let signals = Signals::new()
        .on_project()
        .on_plugin_set()
        .on_project_files();
    let (packages, trust) = (signals.waker(), signals.waker());
    signals
        .on(ui_plugin_manager::packages::subscribe_changes(packages))
        .on(pulsar_project_trust::subscribe_changes(trust))
}

/// The registered sources' announcements, which the plugin set decides: made
/// anew before every reading.
fn registered_signals(held: Option<Signals>) -> Signals {
    let signals = Signals::new()
        .on_project()
        .on_plugin_set()
        .on_settings()
        .on_project_files();
    let wake = signals.waker();
    let signals = signals.on(pulsar_findings::subscribe_registered(wake));
    // The old ones listened until now: a change they heard is not lost.
    drop(held);
    signals
}

/// Run the collectors for the app's lifetime.
pub(crate) fn watch<T: 'static>(cx: &mut Context<T>) {
    follow(cx, fixed(task_signals), TASKS_BURST, (), |_| {
        let (findings, expiry) = editor::collect();
        pulsar_findings::publish(editor::SOURCE, findings);
        expiry
    });
    follow(cx, fixed(crash_signals), BURST, (), |_| {
        pulsar_findings::publish(crash::SOURCE, crash::collect());
        None
    });
    follow(cx, fixed(device_signals), BURST, (), |_| {
        pulsar_findings::publish(device::SOURCE, device::collect());
        None
    });
    follow(
        cx,
        fixed(streaming_signals),
        BURST,
        performance::Performance::default(),
        |performance| {
            let (findings, sample_again) = performance.collect();
            pulsar_findings::publish(performance::SOURCE, findings);
            Some(sample_again)
        },
    );
    follow(cx, fixed(plugins_signals), PROJECT_BURST, (), |_| {
        pulsar_findings::publish(project::SOURCE, project::collect());
        project::plugins_recheck()
    });
    follow(cx, fixed(settings_file_signals), PROJECT_BURST, (), |_| {
        pulsar_findings::publish(project::SETTINGS, project::settings());
        None
    });
    follow(cx, fixed(package_signals), PROJECT_BURST, (), |_| {
        pulsar_findings::publish(project::PACKAGES, project::packages());
        project::packages_recheck()
    });
    follow(
        cx,
        registered_signals,
        BURST,
        BTreeSet::new(),
        |published| {
            *published = pulsar_findings::collect_registered(published);
            pulsar_findings::registered_recheck()
        },
    );
}

#[cfg(test)]
mod tests;
