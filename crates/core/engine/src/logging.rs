//! Logging setup for Pulsar Engine
//
// This module provides logging initialization, formatting, and log file management for the engine.
// It supports colored console output, file logging, and environment-based log filtering.
//
// Usage:
//   Call `logging::init(verbose)` at the start of main().
//   Keep the returned guard alive for the program's duration.

use crate::panic_log;
use chrono::Local;
use directories::ProjectDirs;
use editor_task_queue::SURVIVED_PANIC;
use engine_fs::disk_budget::CappedLog;
use serde_json;
use std::fs;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};
use tracing::Subscriber;
use tracing_subscriber::fmt::{
    format::{FormatEvent, FormatFields, Writer},
    FmtContext,
};
use tracing_subscriber::layer::Context as LayerContext;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;
use ui_log_viewer::publish_live_log_in_task;

/// Per segment of a run's log, of which a [CappedLog] keeps three.
const LOG_SEGMENT_BYTES: u64 = 24 * 1024 * 1024;

#[expect(dead_code)]
pub struct LogGuard(tracing_appender::non_blocking::WorkerGuard);

// std::fs allowed: the engine's own per-user log folder, outside any project
#[expect(clippy::disallowed_methods)]
/// Initializes logging for the engine.
///
/// - `verbose`: If true, enables colored console output with detailed formatting.
/// - Returns: LogGuard, which must be kept alive for file logging.
pub fn init(verbose: bool) -> LogGuard {
    // --- Logging directory setup ---
    let proj_dirs = ProjectDirs::from("com", "Pulsar", "Pulsar_Engine")
        .expect("Could not determine app data directory");
    let appdata_dir = proj_dirs.data_dir();
    let logs_dir = appdata_dir.join("logs");
    if let Err(e) = fs::create_dir_all(&logs_dir) {
        tracing::error!("[Engine] Failed to create logs directory: {e}");
    }
    let now = Local::now();
    let log_folder = logs_dir.join(format!("{}", now.format("%Y-%m-%d_%H-%M-%S")));
    if let Err(e) = fs::create_dir_all(&log_folder) {
        tracing::error!("[Engine] Failed to create log timestamp folder: {e}");
    }
    let engine_log_path = log_folder.join("engine.log");

    // Expose the active log file path for in-process tools like Mission Control.
    std::env::set_var(
        "PULSAR_ENGINE_LOG_FILE",
        engine_log_path.to_string_lossy().to_string(),
    );

    // File appender for engine.log. Capped: a message repeated in a loop must
    // not grow it without bound.
    let engine_log_file = CappedLog::open(&engine_log_path, LOG_SEGMENT_BYTES)
        .or_else(|_| {
            let fallback_dir = std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join("logs");
            fs::create_dir_all(&fallback_dir)?;
            let fallback_path = fallback_dir.join("engine.log");
            std::env::set_var(
                "PULSAR_ENGINE_LOG_FILE",
                fallback_path.to_string_lossy().to_string(),
            );
            CappedLog::open(fallback_path, LOG_SEGMENT_BYTES)
        })
        .expect("Failed to open engine.log for writing");
    let guard = subscribe(engine_log_file, verbose);

    // Record the run, so a crash from here on is reported at the next start.
    record_run(appdata_dir);

    // Earlier runs' logs and the other per-user folders, off this thread.
    let appdata = appdata_dir.to_path_buf();
    // Before any sweep: the declared folders, then the limits the user chose.
    disk_locations::register();
    engine_fs::disk_budget::load_limits(&appdata);
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "engine: trim app data",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("engine"),
        move || engine_fs::disk_budget::sweep_user(&appdata),
    );

    guard
}

fn record_run(appdata: &std::path::Path) {
    let log = std::env::var_os("PULSAR_ENGINE_LOG_FILE").unwrap_or_default();
    engine_fs::crash_reports::start(
        appdata,
        engine_fs::crash_reports::Run {
            stamp: Local::now().format("%Y-%m-%d_%H-%M-%S").to_string(),
            version: engine_and_build(),
            log: log.into(),
        },
    );
    if let Some(files) = engine_fs::crash_reports::crash_files() {
        crate::crash_dump::install(files);
    }
}

/// The version, and the id of this very build, which its debug symbols have too.
fn engine_and_build() -> String {
    let version = env!("CARGO_PKG_VERSION");
    match pulsar_crash::program().and_then(|program| program.build) {
        Some(build) => format!("{version} (build {build})"),
        None => version.to_owned(),
    }
}

/// The log file, shared by the appender's thread and the threads that panic.
#[derive(Clone)]
struct SharedLog(Arc<Mutex<CappedLog>>);

impl Write for SharedLog {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.flush()
    }
}

/// Send the process's tracing output and panics to `log`, and to the console
/// when `verbose`.
pub(crate) fn subscribe(log: CappedLog, verbose: bool) -> LogGuard {
    let log = SharedLog(Arc::new(Mutex::new(log)));
    let (non_blocking, guard) = tracing_appender::non_blocking(log.clone());

    // Set up tracing subscriber with file output (engine.log) and console
    use tracing_subscriber::prelude::*;
    let rust_log = std::env::var("RUST_LOG");
    let env_filter = match rust_log {
        Ok(val) => tracing_subscriber::EnvFilter::new(val),
        Err(_) => tracing_subscriber::EnvFilter::new("info,wgpu_hal=warn,wgpu_core=warn,naga=warn"),
    }
    .add_directive(
        format!("{}=error", panic_log::TARGET)
            .parse()
            .expect("a target and a level are a directive"),
    )
    .add_directive(
        format!("{SURVIVED_PANIC}=error")
            .parse()
            .expect("a target and a level are a directive"),
    );
    // A panic may end the process before the appender's thread gets to write
    // it, so the thread that panics writes it itself. Chosen by the writer, not
    // by two filtered layers: those would hide the filter's level from the
    // logging macros, which skip a disabled level by it.
    let file_writer = (move || log.clone())
        .with_filter(|event| event.target() == panic_log::TARGET)
        .or_else(non_blocking);
    // File log: plain formatting, no ANSI/color codes
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false)
        .with_target(true)
        .with_thread_ids(true);

    let live_layer = LiveLogLayer;

    let registry = tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(live_layer)
        // Routes each editor task's tracing output to that task's own log
        // (the Tasks window), by the task span the output is emitted in.
        .with(editor_task_queue::TaskLogLayer)
        .with(SurvivedPanicLayer);

    if verbose {
        // Console log: keep GorgeousFormatter (with color)
        let console_layer = tracing_subscriber::fmt::layer()
            .with_writer(std::io::stdout)
            .with_target(true)
            .with_thread_ids(true)
            .event_format(GorgeousFormatter);
        registry.with(console_layer).init();
    } else {
        registry.init();
    }
    panic_log::install();

    LogGuard(guard)
}

/// Saves a report of each panic the editor goes on after, wherever it was
/// caught: a plugin library's too (`editor_task_queue::report_survived_panic`).
struct SurvivedPanicLayer;

impl<S: Subscriber> Layer<S> for SurvivedPanicLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _: LayerContext<'_, S>) {
        struct Message(String);
        impl tracing_subscriber::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        if event.metadata().target() == SURVIVED_PANIC {
            let mut message = Message(String::new());
            event.record(&mut message);
            engine_fs::crash_reports::record_survived_panic(&message.0);
        }
    }
}

struct LiveLogLayer;

impl<S> Layer<S> for LiveLogLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &tracing::Event<'_>, ctx: LayerContext<'_, S>) {
        struct MsgVisitor(String);

        impl tracing_subscriber::field::Visit for MsgVisitor {
            fn record_debug(
                &mut self,
                _field: &tracing::field::Field,
                value: &dyn std::fmt::Debug,
            ) {
                if !self.0.is_empty() {
                    self.0.push(' ');
                }
                use std::fmt::Write;
                let _ = write!(self.0, "{:?}", value);
            }

            fn record_str(&mut self, _field: &tracing::field::Field, value: &str) {
                if !self.0.is_empty() {
                    self.0.push(' ');
                }
                self.0.push_str(value);
            }
        }

        let mut visitor = MsgVisitor(String::new());
        event.record(&mut visitor);
        // Which editor task logged it, so a reader can follow one task's lines.
        let task = editor_task_queue::task_of_event(&ctx, event);

        let meta = event.metadata();
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let msg = visitor.0.trim();

        let line = format!("{} {} {}: {}", ts, meta.level(), meta.target(), msg);
        publish_live_log_in_task(line, task);
    }
}

/// Custom event formatter for colored, pretty console output.
pub struct GorgeousFormatter;

impl<S, N> FormatEvent<S, N> for GorgeousFormatter
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        use std::fmt::Write as _;
        let meta = event.metadata();
        let level = *meta.level();
        let now = chrono::Local::now();
        // Elegant, dark-friendly, harmonious colors
        let (level_str, level_color) = match level {
            tracing::Level::ERROR => ("ERROR", "\x1b[1;91m"), // Bold Red
            tracing::Level::WARN => ("WARN ", "\x1b[1;93m"),  // Bold Yellow
            tracing::Level::INFO => ("INFO ", "\x1b[1;94m"),  // Bold Blue
            tracing::Level::DEBUG => ("DEBUG", "\x1b[1;92m"), // Bold Green
            tracing::Level::TRACE => ("TRACE", "\x1b[1;95m"), // Bold Magenta
        };
        // Timestamp: dim cyan
        write!(
            writer,
            "\x1b[2;36m{}\x1b[0m ",
            now.format("%Y-%m-%d %H:%M:%S")
        )?;
        // Level: bold, colored, padded
        write!(writer, "{}{}\x1b[0m ", level_color, level_str)?;
        // Thread ID: dim magenta
        let thread = std::thread::current();
        let thread_id = format!("{:?}", thread.id());
        write!(writer, "\x1b[2;35m[{}]\x1b[0m ", thread_id)?;
        // Target: dim yellow, underlined
        write!(writer, "\x1b[4;2;33m{}\x1b[0m: ", meta.target())?;

        // Capture the message into a string using a visitor
        struct MsgVisitor(String);
        impl tracing_subscriber::field::Visit for MsgVisitor {
            fn record_debug(
                &mut self,
                _field: &tracing::field::Field,
                value: &dyn std::fmt::Debug,
            ) {
                if !self.0.is_empty() {
                    self.0.push(' ');
                }
                use std::fmt::Write;
                let _ = write!(self.0, "{:?}", value);
            }
            fn record_str(&mut self, _field: &tracing::field::Field, value: &str) {
                if !self.0.is_empty() {
                    self.0.push(' ');
                }
                self.0.push_str(value);
            }
        }
        let mut visitor = MsgVisitor(String::new());
        event.record(&mut visitor);
        let msg_buf = visitor.0.trim();

        // Try to pretty-print and colorize JSON if possible, even if embedded
        let mut highlighted = false;
        if let Some(start) = msg_buf.find(['{', '[']) {
            let (prefix, json_candidate) = msg_buf.split_at(start);
            if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(json_candidate) {
                // Print prefix as normal
                writeln!(writer, " {}", prefix.trim_end())?;
                fn color_json(val: &serde_json::Value, buf: &mut String, indent: usize) {
                    match val {
                        serde_json::Value::Object(map) => {
                            buf.push_str("{\n");
                            let len = map.len();
                            for (i, (k, v)) in map.iter().enumerate() {
                                buf.push_str(&"  ".repeat(indent + 1));
                                let _ = write!(buf, "\x1b[36m\"{}\"\x1b[0m: ", k);
                                color_json(v, buf, indent + 1);
                                if i + 1 != len {
                                    buf.push(',');
                                }
                                buf.push('\n');
                            }
                            buf.push_str(&"  ".repeat(indent));
                            buf.push('}');
                        }
                        serde_json::Value::Array(arr) => {
                            buf.push_str("[\n");
                            let len = arr.len();
                            for (i, v) in arr.iter().enumerate() {
                                buf.push_str(&"  ".repeat(indent + 1));
                                color_json(v, buf, indent + 1);
                                if i + 1 != len {
                                    buf.push(',');
                                }
                                buf.push('\n');
                            }
                            buf.push_str(&"  ".repeat(indent));
                            buf.push(']');
                        }
                        serde_json::Value::String(s) => {
                            let _ = write!(buf, "\x1b[32m\"{}\"\x1b[0m", s); // Green
                        }
                        serde_json::Value::Number(n) => {
                            let _ = write!(buf, "\x1b[33m{}\x1b[0m", n); // Yellow
                        }
                        serde_json::Value::Bool(b) => {
                            let _ = write!(buf, "\x1b[35m{}\x1b[0m", b); // Magenta
                        }
                        serde_json::Value::Null => {
                            buf.push_str("\x1b[90mnull\x1b[0m"); // Bright black
                        }
                    }
                }
                let mut json_buf = String::new();
                color_json(&json_val, &mut json_buf, 0);
                write!(writer, "{}", json_buf)?;
                highlighted = true;
            }
        }
        if !highlighted {
            // Not JSON, or no JSON found, print as normal
            write!(writer, " {}", msg_buf)?;
        }
        writeln!(writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_fs::crash_reports::{self, ReportKind};
    use std::time::{Duration, Instant};
    use tracing_subscriber::prelude::*;

    #[test]
    fn a_background_job_that_panics_makes_a_report_and_is_announced() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let run = crash_reports::Run {
            stamp: "now".into(),
            version: "test".into(),
            log: appdata.path().join("engine.log"),
        };
        crash_reports::start(appdata.path(), run);
        // The job runs on another thread, so for all of them.
        tracing_subscriber::registry()
            .with(SurvivedPanicLayer)
            .init();
        editor_task_queue::pools::spawn_background(|| panic!("a job of the test"));

        let start = Instant::now();
        while !crash_reports::take_panic_announcement() {
            assert!(start.elapsed() < Duration::from_secs(20), "it is told");
            std::thread::sleep(Duration::from_millis(5));
        }
        let reports = crash_reports::reports();
        let report = reports.iter().find(|r| r.kind == ReportKind::SurvivedPanic);
        let summary = &report.expect("there is a report").summary;
        assert!(summary.contains("a job of the test"), "{summary}");
        assert!(summary.contains("logging.rs"), "{summary}");
        assert!(!crash_reports::take_panic_announcement(), "told once");
    }
}
