//! The editor this program starts, and asking it to draw.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;

use crate::disk;

/// How long the editor gets to answer. It draws when it can, also without that.
const PATIENCE: Duration = Duration::from_secs(5);

/// What the editor writes of its tool server (`pulsar_mcp`).
#[derive(Deserialize)]
struct Endpoint {
    url: String,
    token: String,
}

/// Start the editor at `program` in `repository`, where it finds its plugins.
pub fn start(program: &Path, repository: &Path, arguments: &[String]) -> Result<Child> {
    let output = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .current_dir(repository)
        .output()
        .context("rustc")?;
    let libraries = String::from_utf8(output.stdout)?;
    // Rust's own library, and the shared ones beside the editor.
    let beside = program.parent().context("the editor is in a folder")?;
    let folders = [Path::new(libraries.trim()), beside];
    let search = if cfg!(windows) {
        "PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let before = std::env::var_os(search).unwrap_or_default();
    let all = folders
        .into_iter()
        .map(Path::to_owned)
        .chain(std::env::split_paths(&before));
    Command::new(program)
        .args(arguments)
        .env(search, std::env::join_paths(all)?)
        // The tool server is how it is asked to draw.
        .env("PULSAR_MCP", "1")
        .current_dir(repository)
        .spawn()
        .with_context(|| program.display().to_string())
}

/// Have every window of the editor drawn again: a view that does not change is
/// not, whatever its code would draw now.
pub fn redraw(id: u32) -> Result<()> {
    let file = pulsar_install_layout::appdata_dir().join(format!("mcp/endpoint-{id}.json"));
    let endpoint = disk::read(&file).context("the editor's tool server is not running")?;
    let endpoint: Endpoint = serde_json::from_slice(&endpoint)?;
    let address = endpoint.url.strip_prefix("http://");
    let (address, path) = address
        .and_then(|address| address.split_once('/'))
        .context("the address of the editor's tool server")?;
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"editor_redraw","arguments":{}}}"#;
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    write!(
        stream,
        "POST /{path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{call}",
        endpoint.token,
        call.len(),
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    if !answer.starts_with("HTTP/1.1 200") || answer.contains("\"isError\":true") {
        bail!(
            "the editor did not draw: {}",
            answer.lines().last().unwrap_or_default()
        );
    }
    Ok(())
}
