//! The server's service thread: locate, spawn, handshake and read.

use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::capabilities;
use crate::error::response_result;
use crate::path_utils::path_to_uri;
use crate::protocol::{self, Connection};
use pulsar_language::spec::{LanguageServerSpec, LocateContext, ServerCommand, ServerContext};

use super::watched_files::WatchedFiles;
use super::*;

/// The body of a server's service thread: locate, spawn, handshake, read.
pub(super) fn run_server(
    spec: &'static LanguageServerSpec,
    files: &[&str],
    baseline: config::Baseline,
    context: Arc<ServerContext>,
    child_slot: Arc<Mutex<Option<Child>>>,
    tx: flume::Sender<Msg>,
    task: &editor_task_queue::TaskContext,
    transport: Transport,
    watches: WatchFolder,
) {
    let label = format!("{}:{}", spec.id, context.root.display());

    task.set_phase("Preparing the workspace");
    if let Some(prepare) = spec.prepare_workspace {
        if let Err(error) = prepare(&context) {
            let _ = tx.send(Msg::Failed(format!(
                "could not prepare the workspace: {error}"
            )));
            return;
        }
    }

    // Start observing after preparation: a generated config is the baseline,
    // even if the filesystem delivers the notification later.
    let _watches = config::watch(&context.root, files, &tx, &baseline);
    if let Transport::Attached(reader, writer) = transport {
        // Already connected: no locating, no spawning, the same conversation.
        let connection = Connection::new(writer, label);
        connection.set_trace(context.settings.trace);
        let _ = tx.send(Msg::Spawned(connection.clone()));
        serve(
            spec,
            context,
            &tx,
            task,
            connection,
            std::io::BufReader::new(reader),
            watches,
        );
        task.set_phase("Exited");
        let _ = tx.send(Msg::Exited("closed its connection".to_string()));
        return;
    }

    task.set_phase("Locating the server");
    let detail_tx = tx.clone();
    let progress = move |text: &str| {
        let _ = detail_tx.send(Msg::Detail(text.to_string()));
    };
    let locate = LocateContext::new(
        &context.project_root,
        context.settings.path.clone(),
        &progress,
    );
    let mut command: ServerCommand = match (spec.locate)(&locate) {
        Ok(command) => command,
        Err(error) => {
            let _ = tx.send(if error.missing {
                Msg::Missing(error.message)
            } else {
                Msg::Failed(error.message)
            });
            return;
        }
    };
    command
        .args
        .extend(context.settings.args.iter().map(std::ffi::OsString::from));
    tracing::info!(
        "[{label}] starting {:?} {:?}",
        command.program,
        command.args
    );

    task.set_phase("Spawning the process");
    let mut process = Command::new(&command.program);
    process
        .args(&command.args)
        .envs(command.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&context.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // A console window must never flash for a server.
        process.creation_flags(0x0800_0000);
    }
    let (stdin, stdout, stderr) = match spawn_for_generation(task, &child_slot, || process.spawn())
    {
        Ok(Some(pipes)) => pipes,
        Ok(None) => {
            let _ = tx.send(Msg::Exited("was stopped".to_string()));
            return;
        }
        Err(error) => {
            let _ = tx.send(Msg::Failed(format!(
                "could not start {} ({}): {error}",
                spec.display_name,
                command.program.display()
            )));
            return;
        }
    };
    // A downloaded version is kept while a server still starts from it.
    if spec.releases.is_some() {
        pulsar_language::managed::Store::user()
            .note_started(&command.program, pulsar_language::managed::now());
    }

    // The server's stderr is its log: it lands in this task's log.
    let span = task.span();
    let stderr_label = label.clone();
    let _ = editor_task_queue::spawn_thread(
        editor_task_queue::ThreadSpec::new(
            format!("lsp stderr: {}", spec.id),
            editor_task_queue::ThreadRole::Io,
        )
        .owner("pulsar_lsp"),
        move || {
            use std::io::BufRead as _;
            span.in_scope(|| {
                for line in std::io::BufReader::new(stderr)
                    .lines()
                    .map_while(|l| l.ok())
                {
                    tracing::info!("[{stderr_label}] {line}");
                }
            });
        },
    );

    let connection = Connection::new(stdin, label.clone());
    connection.set_trace(context.settings.trace);
    let _ = tx.send(Msg::Spawned(connection.clone()));
    serve(
        spec,
        context,
        &tx,
        task,
        connection,
        std::io::BufReader::new(stdout),
        watches,
    );

    // The stream ended: the process is exiting (or was killed).
    task.set_phase("Exited");
    let how = match child_slot.lock().take() {
        Some(mut child) => {
            let status = wait_briefly(&mut child);
            match status {
                Some(status) if status.success() => "exited normally".to_string(),
                Some(status) => format!("exited with {status}"),
                None => "closed its output and was stopped".to_string(),
            }
        }
        // Stopped on purpose: the entity already took the child.
        None => "was stopped".to_string(),
    };
    tracing::info!("[{label}] {how}");
    let _ = tx.send(Msg::Exited(how));
}

/// Locating a server and starting it can both outlive a stop request. Never
/// hold the slot across spawn. Under the same lock as `kill_process` we
/// either hand off the child or take responsibility for reaping it here.
fn spawn_for_generation(
    task: &editor_task_queue::TaskContext,
    slot: &Mutex<Option<Child>>,
    spawn: impl FnOnce() -> std::io::Result<Child>,
) -> std::io::Result<Option<(ChildStdin, ChildStdout, ChildStderr)>> {
    if task.is_cancelled() {
        return Ok(None);
    }
    let mut child = spawn()?;
    if let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    {
        let mut slot = slot.lock();
        if !task.is_cancelled() {
            *slot = Some(child);
            return Ok(Some((stdin, stdout, stderr)));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if task.is_cancelled() {
        Ok(None)
    } else {
        Err(std::io::Error::other(
            "the server's pipes are not available",
        ))
    }
}

/// The conversation with a connected server: the handshake, then reading
/// until the stream ends, answering what the server asks.
pub(super) fn serve(
    spec: &'static LanguageServerSpec,
    context: Arc<ServerContext>,
    tx: &flume::Sender<Msg>,
    task: &editor_task_queue::TaskContext,
    connection: Arc<Connection>,
    reader: impl std::io::BufRead,
    watches: engine_fs::watchers::WatchFolder,
) {
    let label = format!("{}:{}", spec.id, context.root.display());
    task.set_phase("Handshake");
    let init_tx = tx.clone();
    let init_connection = connection.clone();
    let initialize = initialize_params(spec, &context);
    let sent = connection.request_with("initialize", initialize, move |response| {
        match response_result("initialize", &response) {
            Ok(result) => {
                // `initialized` goes out before anything the entity sends next.
                let _ = init_connection.notify("initialized", json!({}));
                let capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
                let _ = init_tx.send(Msg::Initialized { capabilities });
            }
            Err(error) => {
                let _ = init_tx.send(Msg::Failed(error.chain()));
            }
        }
    });
    if let Err(error) = sent {
        let _ = tx.send(Msg::Failed(error.chain()));
        return;
    }

    task.set_phase("Serving");
    task.set_idle(true);
    let watched = WatchedFiles::new(connection.clone(), &context, watches, &label);
    let mut handler = ServerHandler {
        spec,
        context,
        tx: tx.clone(),
        connection: connection.clone(),
        task: task.clone(),
        label,
        watched,
    };
    protocol::run_reader(reader, &connection, &mut handler);
}

/// Wait for a child whose output closed; stop it if it lingers.
fn wait_briefly(child: &mut Child) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn initialize_params(spec: &LanguageServerSpec, context: &ServerContext) -> Value {
    let root_uri = path_to_uri(&context.root);
    let name = context
        .root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "Pulsar", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": root_uri,
        "workspaceFolders": [{ "uri": root_uri, "name": name }],
        "capabilities": capabilities::with_spec((spec.client_capabilities)()),
        "initializationOptions": spec.effective_initialization_options(context),
        "trace": context.settings.trace.as_str(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;

    #[gpui::test]
    fn an_old_reader_cannot_take_the_replacement_child(cx: &mut gpui::TestAppContext) {
        let (language, spec) = pulsar_language::LanguageRegistry::current()
            .server_for_path(Path::new("/p/doc.tl"))
            .expect("registered service test language");
        let diagnostics = cx.new(|_| DiagnosticsStore::new());
        let root = std::env::temp_dir();
        let server = cx.new(|_| {
            LanguageServer::new(
                language,
                spec,
                root.clone(),
                root,
                ServerSettings::default(),
                diagnostics,
            )
        });
        server.update(cx, |server, cx| {
            server.attach(std::io::empty(), std::io::sink(), cx);
            let old_slot = server.child.clone();
            server.stop(StopReason::Requested, cx);
            server.attach(std::io::empty(), std::io::sink(), cx);
            assert!(!Arc::ptr_eq(&old_slot, &server.child));
            server.stop(StopReason::Requested, cx);
        });
    }

    #[test]
    fn a_stop_during_spawn_or_locate_never_publishes_a_child() {
        let service = editor_task_queue::global().persistent_task(
            editor_task_queue::TaskDescription::persistent("test launch", "test"),
            None,
        );
        let task = service.context();
        let slot = Mutex::new(None);
        // Cancel after the OS returned a process but before it enters the
        // slot. Use the test binary in list mode so no server is required.
        let pipes = spawn_for_generation(task, &slot, || {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .arg("--list")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt as _;
                command.creation_flags(0x0800_0000);
            }
            let child = command.spawn()?;
            task.mark_cancelled();
            Ok(child)
        })
        .unwrap();
        assert!(pipes.is_none());
        assert!(slot.lock().is_none());
        let result = spawn_for_generation(task, &slot, || panic!("spawned after stop")).unwrap();
        assert!(result.is_none());
    }
}
