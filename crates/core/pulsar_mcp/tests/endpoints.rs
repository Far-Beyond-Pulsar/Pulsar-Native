//! The endpoint files of several servers on one machine: one file per editor
//! process, each naming its project, so a client reaches the editor of the
//! project it wants instead of only the newest server.

use std::io::{Read, Write};
use std::net::TcpStream;

use pulsar_mcp::{McpConfig, McpServer, list_endpoints_in};
use serde_json::{Value, json};

/// One raw HTTP exchange, as the client's tools do it.
fn ping(port: u16, token: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    raw.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Two editors with MCP on keep their own endpoint files: neither overwrites
/// the other, each names its project, and a client finds the file of the
/// project it wants.
#[test]
fn two_editors_keep_their_own_endpoint_files() {
    let dir = tempfile::tempdir().unwrap();
    let first = McpServer::start(McpConfig {
        project: Some(std::path::PathBuf::from("D:/projects/first")),
        endpoint_file: Some(dir.path().join("endpoint-101.json")),
        ..McpConfig::default()
    })
    .unwrap();
    let second = McpServer::start(McpConfig {
        project: Some(std::path::PathBuf::from("D:/projects/second")),
        endpoint_file: Some(dir.path().join("endpoint-202.json")),
        ..McpConfig::default()
    })
    .unwrap();

    let listed = list_endpoints_in(dir.path());
    assert_eq!(listed.len(), 2, "both files are listed");
    let first_entry = listed.iter().find(|e| e.pid == 101).unwrap();
    let second_entry = listed.iter().find(|e| e.pid == 202).unwrap();
    assert_eq!(
        first_entry.project.as_deref(),
        Some("D:/projects/first"),
        "the first editor names its project"
    );
    assert_eq!(
        second_entry.project.as_deref(),
        Some("D:/projects/second"),
        "the second editor keeps its own file instead of hiding the first"
    );
    assert_eq!(first_entry.url, first.url());
    assert_eq!(first_entry.token, first.token());
    assert_eq!(second_entry.url, second.url());
    assert_eq!(second_entry.token, second.token());

    // A client that knows the project reaches that editor: each server
    // answers with its own token.
    assert_eq!(ping(first.local_addr().port(), &first.token()), 200);
    assert_eq!(ping(second.local_addr().port(), &second.token()), 200);
    assert_eq!(
        ping(first.local_addr().port(), &second.token()),
        401,
        "the tokens stay the editors' own"
    );

    first.stop();
    second.stop();
    assert!(
        !dir.path().join("endpoint-101.json").exists()
            && !dir.path().join("endpoint-202.json").exists(),
        "each server removes its own file"
    );
}

/// A server whose configured port is taken (the first editor's, typically)
/// binds a free port instead, so a second editor still has a reachable
/// server; its endpoint file names the port it got.
#[test]
fn a_server_on_a_taken_port_binds_a_free_one() {
    let dir = tempfile::tempdir().unwrap();
    let first = McpServer::start(McpConfig {
        endpoint_file: Some(dir.path().join("endpoint-1.json")),
        ..McpConfig::default()
    })
    .unwrap();
    let taken = first.local_addr().port();
    let second = McpServer::start(McpConfig {
        port: taken,
        endpoint_file: Some(dir.path().join("endpoint-2.json")),
        ..McpConfig::default()
    })
    .unwrap();
    assert_ne!(
        second.local_addr().port(),
        taken,
        "the second server does not steal the first's port"
    );

    let listed = list_endpoints_in(dir.path());
    let second_entry = listed.iter().find(|e| e.pid == 2).unwrap();
    assert_eq!(
        second_entry.url,
        format!("http://127.0.0.1:{}/mcp", second.local_addr().port()),
        "the endpoint file names the port the server actually got"
    );
    assert_eq!(ping(second.local_addr().port(), &second.token()), 200);

    first.stop();
    second.stop();
}

/// An editor that crashed or was killed leaves its file, with its token. The
/// next server to start removes it, and only it.
#[test]
fn a_starting_server_removes_the_files_of_editors_that_are_gone() {
    let mut gone = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let gone_pid = gone.id();
    gone.wait().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, body: &str| {
        let file = dir.path().join(name);
        std::fs::write(&file, body).unwrap();
        file
    };
    let body = |pid: u32| json!({"url": "u", "token": "t", "pid": pid}).to_string();
    let left = write(&format!("endpoint-{gone_pid}.json"), &body(gone_pid));
    let running = write("endpoint-1.json", &body(std::process::id()));
    let unrelated = write("notes.json", "{}");
    let server = McpServer::start(McpConfig {
        endpoint_file: Some(dir.path().join("endpoint-2.json")),
        ..McpConfig::default()
    })
    .unwrap();
    for _ in 0..500 {
        if !left.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!left.exists(), "the file of an editor that is gone stays");
    assert!(running.exists() && unrelated.exists());
    assert!(dir.path().join("endpoint-2.json").exists());
    server.stop();
}

/// Unparsable and unrelated files in the endpoint directory are skipped, not
/// errors: a half-written or foreign file does not hide the real ones.
#[test]
fn list_endpoints_skips_what_it_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("endpoint-303.json"), "{ not json").unwrap();
    std::fs::write(dir.path().join("endpoint.json"), "{}").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
    let server = McpServer::start(McpConfig {
        endpoint_file: Some(dir.path().join("endpoint-404.json")),
        ..McpConfig::default()
    })
    .unwrap();
    let listed = list_endpoints_in(dir.path());
    assert_eq!(listed.len(), 1, "only the real endpoint file is listed");
    assert_eq!(listed[0].pid, 404);
    server.stop();
}

/// The endpoint file names the project the server was given, and a later
/// `set_endpoint_project` rewrites it (the editor opened its project after
/// the server started).
#[test]
fn the_endpoint_file_names_the_project_and_follows_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("endpoint-505.json");
    let mut server = McpServer::start(McpConfig {
        endpoint_file: Some(file.clone()),
        ..McpConfig::default()
    })
    .unwrap();
    let read = || -> Value {
        let bytes = std::fs::read(&file).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    };
    assert!(
        read().get("project").is_none(),
        "no project until one is open"
    );
    server.set_endpoint_project(Some(std::path::PathBuf::from("D:/projects/later")));
    assert_eq!(read()["project"], "D:/projects/later");
    assert_eq!(
        server.endpoint_project(),
        Some(std::path::Path::new("D:/projects/later"))
    );
    server.set_endpoint_project(None);
    assert!(
        read().get("project").is_none(),
        "the project is cleared again"
    );
    server.stop();
}
