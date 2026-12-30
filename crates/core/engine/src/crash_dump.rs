//! A minidump of a native crash (an access violation and the like), written
//! where the next run's crash report picks it up
//! (`engine_fs::crash_reports`). Windows only: elsewhere the report has the
//! log alone. A panic is not a native crash: `panic_log` has it.
//!
//! `pulsar_crash` catches the crash and hands it to the thread made here,
//! which has a whole stack even when the crash is a stack overflow.

use std::path::PathBuf;

/// Write a dump to `path` if this process crashes.
pub(crate) fn install(path: PathBuf) {
    let Some(watch) = pulsar_crash::watch() else {
        return;
    };
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "engine: crash dump writer",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("engine"),
        move || {
            let crash = watch.wait();
            let written = engine_fs::crash_reports::create_dump_file(&path)
                .and_then(|file| crash.write_dump(&file));
            if let Err(error) = written {
                tracing::error!(target: crate::panic_log::TARGET, "could not write a crash dump: {error}");
            }
            crash.end();
        },
    );
}
