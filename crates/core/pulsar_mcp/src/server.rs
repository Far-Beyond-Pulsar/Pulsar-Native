//! The server: a listener and a few workers, each an editor service with a
//! heartbeat (so the Tasks window lists them, a stall is reported, and no raw
//! thread exists), bound to loopback only.
//!
//! The token and the address are written to an endpoint file in the per-user
//! app data (not the project: a project is often under version control), which
//! is how a client on the same machine finds the server. There is one file per
//! editor process (`endpoint-<pid>.json`), naming the project its editor has
//! open, so a second editor started with MCP on does not hide the first:
//! [`list_endpoints`] reads them all and a client picks the project it wants.
//! A file is removed when its server stops; the file of an editor that crashed
//! or was killed, when the next server starts.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole, spawn_service};

use crate::http::{self, Policy};

/// Workers answering requests. A tool that waits (`logs_wait`) holds one for up
/// to its timeout, so there are several.
const WORKERS: usize = 4;

/// How to start the server.
#[derive(Clone, Debug, Default)]
pub struct McpConfig {
    /// The loopback port; `0` lets the system pick one. When the port is
    /// taken (another editor's server on this machine, typically), the server
    /// binds a free port instead and the endpoint file names the one it got.
    pub port: u16,
    /// The bearer token; a fresh random one when `None`.
    pub token: Option<String>,
    /// The project this server's editor has open, named in the endpoint file
    /// so a client can tell the editors apart; `None` until one is open.
    pub project: Option<PathBuf>,
    /// Where to write the endpoint file (`url`, `token`); none when `None`.
    pub endpoint_file: Option<PathBuf>,
}

/// The directory the endpoint files live in: `<app data>/mcp`.
pub fn endpoint_dir() -> PathBuf {
    pulsar_install_layout::appdata_dir().join("mcp")
}

/// The per-user endpoint file this process's server writes:
/// `<app data>/mcp/endpoint-<pid>.json`. One file per editor process, so a
/// second editor started with MCP on keeps its own token instead of
/// overwriting the first editor's.
pub fn default_endpoint_file() -> PathBuf {
    endpoint_dir().join(format!("endpoint-{}.json", std::process::id()))
}

/// One server's endpoint file, as [`list_endpoints`] reads it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct EndpointInfo {
    /// The file it was read from.
    pub file: PathBuf,
    /// The server process's id (the file name's).
    pub pid: u32,
    /// The URL a client posts to.
    pub url: String,
    /// The bearer token.
    pub token: String,
    /// The project the server's editor has open, when it names one.
    pub project: Option<String>,
}

/// Every endpoint file in `dir` that parses, by the server process's id.
/// Files that are not `endpoint-<pid>.json`, or whose content does not parse,
/// are skipped. A file whose process died without removing it stays until the
/// next server starts.
pub fn list_endpoints_in(dir: &Path) -> Vec<EndpointInfo> {
    let entries = match engine_fs::virtual_fs::list_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut endpoints = Vec::new();
    for entry in entries {
        if entry.is_dir {
            continue;
        }
        let Some(pid) = pid_in_name(&entry.name) else {
            continue;
        };
        let bytes = match engine_fs::virtual_fs::read_file(&dir.join(&entry.name)) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let (Some(url), Some(token)) = (
            value.get("url").and_then(serde_json::Value::as_str),
            value.get("token").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        endpoints.push(EndpointInfo {
            file: dir.join(&entry.name),
            pid,
            url: url.to_owned(),
            token: token.to_owned(),
            project: value
                .get("project")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        });
    }
    endpoints.sort_by_key(|endpoint| endpoint.pid);
    endpoints
}

/// The process id in an endpoint file's name, `None` for another file.
fn pid_in_name(name: &str) -> Option<u32> {
    name.strip_prefix("endpoint-")?
        .strip_suffix(".json")?
        .parse()
        .ok()
}

/// Remove the endpoint files in `dir` whose process is gone: it crashed or was
/// killed, and its file, token included, would stay for good. The process is
/// the one the file names, or its name does when it does not parse. `own` is
/// the starting server's file, which may be half written as this runs.
fn remove_left_endpoints(dir: &Path, own: Option<&Path>) {
    let Ok(entries) = engine_fs::virtual_fs::list_dir(dir) else {
        return;
    };
    let mut system = sysinfo::System::new();
    for entry in entries {
        let Some(named) = pid_in_name(&entry.name).filter(|_| !entry.is_dir) else {
            continue;
        };
        let file = dir.join(&entry.name);
        if own.and_then(Path::file_name) == file.file_name() {
            continue;
        }
        let written = engine_fs::virtual_fs::read_file(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|value| u32::try_from(value.get("pid")?.as_u64()?).ok());
        let pid = sysinfo::Pid::from_u32(written.unwrap_or(named));
        system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[pid]),
            true,
            sysinfo::ProcessRefreshKind::nothing(),
        );
        if system.process(pid).is_some() {
            continue;
        }
        if let Err(error) = engine_fs::virtual_fs::delete_path(&file) {
            tracing::debug!(file = %file.display(), "could not remove a left MCP endpoint file: {error}");
        }
    }
}

/// Every endpoint file the user's servers write: one per editor process with
/// MCP on, each naming its project, so a client can reach the editor of the
/// project it wants.
pub fn list_endpoints() -> Vec<EndpointInfo> {
    list_endpoints_in(&endpoint_dir())
}

/// A fresh random token: 256 bits, hex.
pub fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// A running server.
pub struct McpServer {
    addr: SocketAddr,
    token: String,
    project: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    services: Vec<ServiceHandle<()>>,
    endpoint_file: Option<PathBuf>,
}

impl McpServer {
    /// Bind `127.0.0.1:<port>` and start the acceptor and the workers. When
    /// `port` is taken, a free port is bound instead (a second editor with
    /// MCP on this machine then still has a reachable server); the address
    /// and the endpoint file name the port the server actually got.
    pub fn start(config: McpConfig) -> std::io::Result<Self> {
        let wanted = SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port);
        let listener = match TcpListener::bind(wanted) {
            Ok(listener) => listener,
            Err(error) if config.port != 0 => {
                tracing::warn!(
                    port = config.port,
                    %error,
                    "MCP port is in use; binding a free port instead"
                );
                TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?
            }
            Err(error) => return Err(error),
        };
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let token = config.token.unwrap_or_else(new_token);
        let policy = Policy {
            port: addr.port(),
            token: token.clone(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (send, receive) = mpsc::channel::<std::net::TcpStream>();
        let receive = Arc::new(Mutex::new(receive));
        let mut services = Vec::new();

        for index in 0..WORKERS {
            let policy = policy.clone();
            let receive = Arc::clone(&receive);
            let stop = Arc::clone(&stop);
            services.push(spawn_service(
                ServiceDescription::new(
                    format!("MCP worker {}", index + 1),
                    "mcp",
                    format!("mcp-worker-{}", index + 1),
                    ThreadRole::Service,
                )
                .owner("pulsar_mcp")
                .heartbeat(Duration::from_secs(5)),
                move |ctx| {
                    ctx.set_phase("Waiting for a request");
                    while !stop.load(Ordering::Acquire) && !ctx.is_cancelled() {
                        ctx.heartbeat();
                        // Idle also while another worker holds the queue's lock.
                        ctx.set_idle(true);
                        let next = receive
                            .lock()
                            .map(|receiver| receiver.recv_timeout(Duration::from_millis(250)))
                            .unwrap_or(Err(RecvTimeoutError::Disconnected));
                        ctx.set_idle(false);
                        match next {
                            Ok(stream) => {
                                ctx.set_phase("Serving a request");
                                http::serve(stream, &policy);
                                ctx.set_phase("Waiting for a request");
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                },
            )?);
        }

        let accept_stop = Arc::clone(&stop);
        let own = config.endpoint_file.clone();
        services.push(spawn_service(
            ServiceDescription::new("MCP server", "mcp", "mcp-accept", ThreadRole::Service)
                .owner("pulsar_mcp")
                .heartbeat(Duration::from_secs(5)),
            move |ctx| {
                if let Some(dir) = own.as_deref().and_then(Path::parent) {
                    ctx.set_phase("Removing the endpoint files of closed editors");
                    remove_left_endpoints(dir, own.as_deref());
                }
                ctx.set_phase("Accepting connections");
                tracing::info!(%addr, "MCP server listening (loopback only, bearer token required)");
                while !accept_stop.load(Ordering::Acquire) && !ctx.is_cancelled() {
                    ctx.heartbeat();
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            if send.send(stream).is_err() {
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(30));
                        }
                        Err(error) => {
                            tracing::warn!(%error, "MCP server: accept failed");
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    }
                }
                tracing::info!("MCP server stopped");
            },
        )?);

        let server = Self {
            addr,
            token,
            project: config.project,
            stop,
            services,
            endpoint_file: config.endpoint_file,
        };
        if let Some(file) = &server.endpoint_file {
            server.write_endpoint(file);
        }
        Ok(server)
    }

    /// The bound address (`127.0.0.1:<port>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The endpoint a client posts to.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.addr.port())
    }

    /// The bearer token.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The project named in the endpoint file, `None` when it names none.
    pub fn endpoint_project(&self) -> Option<&Path> {
        self.project.as_deref()
    }

    /// Name another project in the endpoint file: the editor opened (or moved
    /// to) a project after the server started. Rewrites the file.
    pub fn set_endpoint_project(&mut self, project: Option<PathBuf>) {
        self.project = project;
        if let Some(file) = self.endpoint_file.clone() {
            self.write_endpoint(&file);
        }
    }

    /// A `.mcp.json` a client can use: the URL and the `Authorization`
    /// header. It holds the token, so it is written to nothing the project
    /// shares.
    pub fn client_config(&self) -> serde_json::Value {
        serde_json::json!({
            "mcpServers": {
                "pulsar": {
                    "type": "http",
                    "url": self.url(),
                    "headers": { "Authorization": format!("Bearer {}", self.token) },
                }
            }
        })
    }

    fn write_endpoint(&self, file: &Path) {
        let mut body = serde_json::json!({
            "url": self.url(),
            "token": self.token,
            "pid": std::process::id(),
            "client_config": self.client_config(),
        });
        if let Some(project) = &self.project {
            body["project"] = serde_json::Value::String(project.to_string_lossy().into_owned());
        }
        let write = || -> Result<(), String> {
            if let Some(dir) = file.parent() {
                engine_fs::virtual_fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            engine_fs::virtual_fs::write_file(
                file,
                serde_json::to_string_pretty(&body)
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            )
            .map_err(|e| e.to_string())
        };
        match write() {
            Ok(()) => tracing::info!(file = %file.display(), "MCP endpoint file written"),
            Err(error) => {
                tracing::warn!(file = %file.display(), "could not write the MCP endpoint file: {error}")
            }
        }
    }

    /// Stop the server: the services end, the endpoint file goes.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        for service in self.services.drain(..) {
            service.request_stop();
            let _ = service.join();
        }
        if let Some(file) = self.endpoint_file.take() {
            let _ = engine_fs::virtual_fs::delete_path(&file);
        }
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}
