//! Rescanning for devices from the editor: the platform plugins do the
//! looking, this runs each of their looks off the UI thread under one editor
//! task.

use gpui::{App, AsyncApp};
use rust_i18n::t;

/// Start a scan unless one is already running. Each platform's devices appear
/// as soon as it has them; the list says it is scanning until all answered.
pub fn refresh(cx: &mut App) {
    let Some(looks) = pulsar_platforms::scan() else {
        return;
    };
    let executor = cx.background_executor().clone();
    let description = editor_task_queue::TaskDescription::new(
        t!("Build.Devices.TaskTitle").to_string(),
        "Devices",
        editor_task_queue::TaskDuration::Short,
    );
    cx.spawn(async move |_: &mut AsyncApp| {
        editor_task_queue::tracked(description, async move {
            // Spawned together: one slow tool does not hold up the others.
            let looks: Vec<_> = looks.into_iter().map(|look| executor.spawn(look)).collect();
            for look in looks {
                look.await;
            }
        })
        .await;
    })
    .detach();
}
