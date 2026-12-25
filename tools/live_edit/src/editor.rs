//! The editor this program starts, and asking it for something.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{cargo, disk};

/// How long the editor gets to answer. It draws when it can, also without that.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long it gets to write a big level down, and then to end.
const WRITING: Duration = Duration::from_secs(60);

/// What an editor left for the next one.
pub struct Work {
    folder: PathBuf,
    /// The project it had open.
    project: Option<String>,
}

/// What the editor writes of its tool server (`pulsar_mcp`).
#[derive(Deserialize)]
struct Endpoint {
    url: String,
    token: String,
}

/// Start the editor at `program` in `repository`, where it finds its plugins, to go
/// on with `work`.
pub fn start(
    program: &Path,
    repository: &Path,
    arguments: &[String],
    work: Option<&Work>,
    link: &str,
) -> Result<Child> {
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
    let mut command = cargo::outside(program);
    if let Some(work) = work {
        command.env("PULSAR_CONTINUE_FROM", &work.folder);
        // One opened from the editor's own list.
        let named = arguments.iter().any(|word| word == "--project-path");
        if let (false, Some(project)) = (named, &work.project) {
            command.args(["--project-path", project]);
        }
    }
    command
        .args(arguments)
        .env(search, std::env::join_paths(all)?)
        // How its Reload Code button reaches this program.
        .env(live_edit_link::LINK, link)
        // The tool server is how it is asked to draw.
        .env("PULSAR_MCP", "1")
        .current_dir(repository)
        .spawn()
        .with_context(|| program.display().to_string())
}

/// Have every window of the editor drawn again: a view that does not change is
/// not, whatever its code would draw now.
pub fn redraw(id: u32) -> Result<()> {
    call(id, "editor_redraw", &json!({}), PATIENCE).map(drop)
}

/// Have the editor end and leave what is open in `folder`, where the next one takes
/// it from. An editor that would lose something goes on, and this is an error.
pub fn hand_over(editor: &mut Child, folder: &Path) -> Result<Work> {
    let arguments = json!({ "folder": folder });
    let left = call(editor.id(), "editor_hand_over", &arguments, WRITING)?;
    let started = Instant::now();
    while editor.try_wait()?.is_none() {
        if started.elapsed() > WRITING {
            // Its work is written.
            editor.kill()?;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(Work {
        folder: folder.to_owned(),
        project: left["project"].as_str().map(str::to_owned),
    })
}

/// Call a tool of the editor; its answer.
fn call(id: u32, tool: &str, arguments: &Value, patience: Duration) -> Result<Value> {
    let file = pulsar_install_layout::appdata_dir().join(format!("mcp/endpoint-{id}.json"));
    let endpoint = disk::read(&file).context("the editor's tool server is not running")?;
    let endpoint: Endpoint = serde_json::from_slice(&endpoint)?;
    let address = endpoint.url.strip_prefix("http://");
    let (address, path) = address
        .and_then(|address| address.split_once('/'))
        .context("the address of the editor's tool server")?;
    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let request = format!(
        "POST /{path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{call}",
        endpoint.token,
        call.len(),
    );
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(patience))?;
    stream.write_all(request.as_bytes())?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let (head, body) = answer.split_once("\r\n\r\n").context("no answer")?;
    if !head.starts_with("HTTP/1.1 200") {
        bail!("{}", head.lines().next().unwrap_or_default());
    }
    let answer: Value = serde_json::from_str(body)?;
    let result = &answer["result"];
    if result["isError"] == true || result.is_null() {
        let words = result["content"][0]["text"].as_str();
        bail!("{}", words.map_or_else(|| body.to_owned(), str::to_owned));
    }
    Ok(result["structuredContent"].clone())
}
