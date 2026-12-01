//! Noticing VR runtimes. A runtime is looked for by its server process:
//! asking OpenXR itself can start the runtime's app, which looking must not.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::time::Duration;

use editor_task_queue::{ServiceDescription, ThreadRole};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

/// How often the processes are looked through.
const EVERY: Duration = Duration::from_secs(3);

/// Server processes of VR runtimes, lower case, without `.exe`: SteamVR,
/// Meta, Virtual Desktop, Monado, WiVRn.
const SERVERS: &[&str] = &[
    "vrserver",
    "ovrserver_x64",
    "virtualdesktop.streamer",
    "monado-service",
    "wivrn-server",
];

static RUNNING: AtomicBool = AtomicBool::new(false);
static WATCHING: Once = Once::new();

fn is_server(process: &str) -> bool {
    let name = process.to_ascii_lowercase();
    SERVERS.contains(&name.strip_suffix(".exe").unwrap_or(&name))
}

fn look(system: &mut System) -> bool {
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system
        .processes()
        .values()
        .any(|process| is_server(&process.name().to_string_lossy()))
}

/// Looks now, on this thread (at startup, before the watcher has).
pub(crate) fn runtime_running_now() -> bool {
    let running = look(&mut System::new());
    RUNNING.store(running, Ordering::Relaxed);
    running
}

/// Whether a VR runtime was running when last looked.
pub(crate) fn runtime_running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Starts the watcher, once.
pub(crate) fn ensure_watching() {
    WATCHING.call_once(|| {
        let description =
            ServiceDescription::new("VR runtime watcher", "vr", "vr-watch", ThreadRole::Service)
                .owner("pulsar_vr_runtime")
                .heartbeat(EVERY * 4);
        let started = editor_task_queue::spawn_service(description, |task| {
            let mut system = System::new();
            while !task.is_cancelled() {
                RUNNING.store(look(&mut system), Ordering::Relaxed);
                task.heartbeat();
                std::thread::park_timeout(EVERY);
            }
        });
        if let Err(error) = started {
            tracing::warn!("Cannot watch for VR runtimes: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_runtime_servers_count() {
        assert!(is_server("vrserver.exe"));
        assert!(is_server("OVRServer_x64.exe"));
        assert!(is_server("monado-service"));
        assert!(!is_server("steam.exe"));
        assert!(!is_server("pulsar_engine.exe"));
    }
}
