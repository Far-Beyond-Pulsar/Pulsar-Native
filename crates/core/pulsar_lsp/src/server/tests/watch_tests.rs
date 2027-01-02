use super::*;
use crate::path_utils::path_to_uri;
use crate::protocol::Connection;
use crate::server::process::serve;
use crate::testing::{scripted_server, Reply, ScriptedServer};
use engine_fs::watchers::{watch_folder, FileWatch};
use pulsar_language::spec::{LocateError, ReadinessRule, RootStrategy, ServerHooks};
use serde_json::{json, Value};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(20);
const CREATED: u64 = 1;
const CHANGED: u64 = 2;
const DELETED: u64 = 3;
const KIND_CREATE: u64 = 1;
const KIND_CHANGE: u64 = 2;

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = engine_fs::normalize_absolute_path(
        engine_fs::virtual_fs::canonicalize(dir.path()).unwrap(),
    );
    engine_fs::open_project_file_index(&root)
        .unwrap()
        .expect("a local project index");
    (dir, root)
}

fn wait(received: &flume::Receiver<Value>, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = received
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        if matches(&message) {
            return message;
        }
    }
}

struct Running {
    connection: Arc<Connection>,
    received: flume::Receiver<Value>,
    barrier: Option<(FileWatch, mpsc::Receiver<()>)>,
    _persistent: editor_task_queue::PersistentTask,
    _serving: JoinHandle<()>,
}

fn launch(
    root: &Path,
    spec: &'static LanguageServerSpec,
    script: impl FnMut(&Value, &Reply) + Send + 'static,
) -> Running {
    let ScriptedServer {
        reader,
        writer,
        received,
    } = scripted_server(script);
    let connection = Connection::new(writer, "test");
    let trigger = connection.clone();
    let persistent = editor_task_queue::global().persistent_task(
        editor_task_queue::TaskDescription::persistent("watched files test", "test"),
        None,
    );
    let task = persistent.context().clone();
    let (tx, _rx) = flume::unbounded();
    let context = Arc::new(ServerContext {
        root: root.to_owned(),
        project_root: root.to_owned(),
        settings: ServerSettings::default(),
    });
    let serving = std::thread::spawn(move || {
        serve(
            spec,
            context,
            &tx,
            &task,
            connection,
            BufReader::new(reader),
            engine_fs::watchers::watch_folder_boxed,
        );
    });
    Running {
        connection: trigger,
        received,
        barrier: None,
        _persistent: persistent,
        _serving: serving,
    }
}

impl Running {
    fn watch_bursts(&mut self, root: &Path) {
        let (told, heard) = mpsc::channel();
        let barrier = watch_folder(root.to_owned(), move |_| {
            let _ = told.send(());
        });
        self.barrier = Some((barrier, heard));
    }

    fn wait_burst(&self) {
        self.barrier
            .as_ref()
            .expect("watching bursts")
            .1
            .recv_timeout(WAIT)
            .expect("a watcher burst");
    }

    fn trigger(&self, method: &str) {
        self.connection.notify(method, json!({})).unwrap();
    }

    fn notification(&self) -> Value {
        wait(
            &self.received,
            "workspace/didChangeWatchedFiles",
            |message| message["method"] == "workspace/didChangeWatchedFiles",
        )
    }

    fn assert_no_notification_sent(&self) {
        self.trigger("test/barrier");
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .received
                .recv_timeout(left)
                .expect("the barrier trigger");
            if message["method"] == "test/barrier" {
                break;
            }
            seen.push(message);
        }
        let notifications: Vec<&Value> = seen
            .iter()
            .filter(|message| message["method"] == "workspace/didChangeWatchedFiles")
            .collect();
        assert!(
            notifications.is_empty(),
            "unexpected watched file notification: {notifications:?}"
        );
    }

    fn unregister(&self) {
        self.trigger("test/unregister");
        wait(&self.received, "unregister response", |message| {
            message.get("id").and_then(Value::as_str) == Some("unregister")
        });
    }
}

fn start(root: &Path, watchers: Value) -> Running {
    let registration = json!({
        "registrations": [{
            "id": "watch",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": watchers }
        }]
    });
    let unregistration = json!({
        "unregisterations": [{
            "id": "watch",
            "method": "workspace/didChangeWatchedFiles"
        }]
    });
    let mut running = launch(root, spec(), move |message, reply| {
        match message["method"].as_str() {
            Some("initialize") => reply.result(&message["id"], json!({ "capabilities": {} })),
            Some("initialized") => reply.request(
                json!("register"),
                "client/registerCapability",
                registration.clone(),
            ),
            Some("test/unregister") => reply.request(
                json!("unregister"),
                "client/unregisterCapability",
                unregistration.clone(),
            ),
            _ => {}
        }
    });
    wait(&running.received, "registration response", |message| {
        message.get("id").and_then(Value::as_str) == Some("register")
    });
    running.watch_bursts(root);
    running
}

fn changes_of(notification: &Value) -> &Vec<Value> {
    notification["params"]["changes"]
        .as_array()
        .expect("a changes array")
}

fn change_type(changes: &[Value], name: &str) -> u64 {
    changes
        .iter()
        .find(|change| change["uri"].as_str().unwrap().ends_with(name))
        .unwrap_or_else(|| panic!("no change for {name}: {changes:?}"))["type"]
        .as_u64()
        .unwrap()
}

#[test]
fn created_changed_and_deleted_files_arrive_together() {
    let (_dir, root) = project();
    std::fs::write(root.join("changed.rs"), "old").unwrap();
    std::fs::write(root.join("deleted.rs"), "bye").unwrap();
    let running = start(&root, json!([{ "globPattern": "**/*.rs" }]));

    std::fs::write(root.join("changed.rs"), "a longer changed body").unwrap();
    std::fs::write(root.join("created.rs"), "new").unwrap();
    std::fs::remove_file(root.join("deleted.rs")).unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 3, "{changes:?}");
    assert_eq!(change_type(changes, "/created.rs"), CREATED);
    assert_eq!(change_type(changes, "/changed.rs"), CHANGED);
    assert_eq!(change_type(changes, "/deleted.rs"), DELETED);
    running.assert_no_notification_sent();
}

#[test]
fn more_than_thirty_two_changed_files_all_arrive() {
    let (_dir, root) = project();
    for i in 0..40 {
        std::fs::write(root.join(format!("f{i}.rs")), "old").unwrap();
    }
    let running = start(&root, json!([{ "globPattern": "**/*.rs" }]));
    for i in 0..40 {
        std::fs::write(root.join(format!("f{i}.rs")), format!("changed body {i}")).unwrap();
    }
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 40, "{changes:?}");
    assert!(changes.iter().all(|change| change["type"] == CHANGED));
    running.assert_no_notification_sent();
}

#[test]
fn unmatched_files_and_disallowed_kinds_send_nothing() {
    let (_dir, root) = project();
    std::fs::write(root.join("keep.rs"), "old").unwrap();
    std::fs::write(root.join("other.txt"), "old").unwrap();
    let running = start(
        &root,
        json!([{ "globPattern": "**/*.rs", "kind": KIND_CREATE | KIND_CHANGE }]),
    );

    std::fs::write(root.join("other.txt"), "changed body").unwrap();
    std::fs::remove_file(root.join("keep.rs")).unwrap();
    running.wait_burst();
    running.assert_no_notification_sent();

    std::fs::write(root.join("fresh.rs"), "new").unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(change_type(changes, "/fresh.rs"), CREATED);
}

#[test]
fn unregistered_watchers_send_nothing() {
    let (_dir, root) = project();
    let running = start(&root, json!([{ "globPattern": "**/*.rs" }]));
    std::fs::write(root.join("before.rs"), "first").unwrap();
    running.wait_burst();
    assert_eq!(changes_of(&running.notification()).len(), 1);

    running.unregister();
    std::fs::write(root.join("after.rs"), "second").unwrap();
    running.wait_burst();
    running.assert_no_notification_sent();
}

#[test]
fn malformed_registration_does_not_stop_the_server() {
    let (_dir, root) = project();
    let malformed = json!({
        "registrations": [
            null,
            {
                "id": "bad",
                "method": "workspace/didChangeWatchedFiles",
                "registerOptions": {
                    "watchers": [
                        null,
                        { "globPattern": "[" },
                        { "globPattern": { "baseUri": 7, "pattern": "x" } },
                        { "kind": 1 }
                    ]
                }
            },
            { "id": "other", "method": "workspace/somethingElse" }
        ]
    });
    let valid = json!({
        "registrations": [{
            "id": "watch",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": [{ "globPattern": "**/*.rs" }] }
        }]
    });
    let mut running = launch(&root, spec(), move |message, reply| {
        match message["method"].as_str() {
            Some("initialize") => reply.result(&message["id"], json!({ "capabilities": {} })),
            Some("initialized") => reply.request(
                json!("malformed"),
                "client/registerCapability",
                malformed.clone(),
            ),
            Some("test/valid") => {
                reply.request(json!("valid"), "client/registerCapability", valid.clone())
            }
            _ => {}
        }
    });
    let reply = wait(&running.received, "malformed reply", |message| {
        message.get("id").and_then(Value::as_str) == Some("malformed")
    });
    assert_eq!(reply["result"], Value::Null);
    running.trigger("test/valid");
    wait(&running.received, "valid reply", |message| {
        message.get("id").and_then(Value::as_str) == Some("valid")
    });
    running.watch_bursts(&root);

    std::fs::write(root.join("ok.rs"), "works").unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(change_type(changes, "/ok.rs"), CREATED);
}

#[test]
fn patterns_honor_relative_bases_braces_and_single_star() {
    let (_dir, root) = project();
    std::fs::create_dir_all(root.join("src/nested")).unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let base = path_to_uri(&root.join("src"));
    let running = start(
        &root,
        json!([
            { "globPattern": "*.rs" },
            {
                "globPattern": {
                    "baseUri": base,
                    "pattern": "*.{ts,tsx}"
                }
            }
        ]),
    );
    std::fs::write(root.join("top.rs"), "x").unwrap();
    std::fs::write(root.join("sub/deep.rs"), "x").unwrap();
    std::fs::write(root.join("src/a.ts"), "x").unwrap();
    std::fs::write(root.join("src/b.tsx"), "x").unwrap();
    std::fs::write(root.join("src/nested/c.ts"), "x").unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 3, "{changes:?}");
    for name in ["/top.rs", "/src/a.ts", "/src/b.tsx"] {
        assert_eq!(change_type(changes, name), CREATED, "{name}");
    }
}

#[test]
fn deleting_a_folder_reports_every_file_in_it_deleted() {
    let (_dir, root) = project();
    std::fs::create_dir_all(root.join("gone/nested")).unwrap();
    std::fs::write(root.join("gone/a.rs"), "a").unwrap();
    std::fs::write(root.join("gone/nested/b.rs"), "b").unwrap();
    let running = start(&root, json!([{ "globPattern": "**/*.rs" }]));

    std::fs::remove_dir_all(root.join("gone")).unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(change_type(changes, "/gone/a.rs"), DELETED);
    assert_eq!(change_type(changes, "/gone/nested/b.rs"), DELETED);
}

#[test]
fn renaming_a_folder_reports_old_files_deleted_and_new_files_created() {
    let (_dir, root) = project();
    std::fs::create_dir_all(root.join("old/nested")).unwrap();
    std::fs::write(root.join("old/a.rs"), "a").unwrap();
    std::fs::write(root.join("old/nested/b.rs"), "b").unwrap();
    let running = start(&root, json!([{ "globPattern": "**/*.rs" }]));

    std::fs::rename(root.join("old"), root.join("new")).unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 4, "{changes:?}");
    assert_eq!(change_type(changes, "/old/a.rs"), DELETED);
    assert_eq!(change_type(changes, "/old/nested/b.rs"), DELETED);
    assert_eq!(change_type(changes, "/new/a.rs"), CREATED);
    assert_eq!(change_type(changes, "/new/nested/b.rs"), CREATED);
}

#[test]
fn a_change_survives_a_second_registration() {
    let (_dir, root) = project();
    std::fs::write(root.join("a.rs"), "old").unwrap();
    let first = json!({
        "registrations": [{
            "id": "first",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": [{ "globPattern": "**/*.rs" }] }
        }]
    });
    let second = json!({
        "registrations": [{
            "id": "second",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": [{ "globPattern": "**/*.txt" }] }
        }]
    });
    let mut running = launch(&root, spec(), move |message, reply| {
        match message["method"].as_str() {
            Some("initialize") => reply.result(&message["id"], json!({ "capabilities": {} })),
            Some("initialized") => {
                reply.request(json!("first"), "client/registerCapability", first.clone())
            }
            Some("test/register-second") => {
                reply.request(json!("second"), "client/registerCapability", second.clone())
            }
            _ => {}
        }
    });
    wait(&running.received, "first registration", |message| {
        message.get("id").and_then(Value::as_str) == Some("first")
    });
    running.watch_bursts(&root);

    std::fs::write(root.join("a.rs"), "a changed body").unwrap();
    running.trigger("test/register-second");
    wait(&running.received, "second registration", |message| {
        message.get("id").and_then(Value::as_str) == Some("second")
    });
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(change_type(changes, "/a.rs"), CHANGED);
}

#[test]
fn a_server_that_stops_reading_does_not_block_the_index_watcher() {
    let (_dir, root) = project();
    let names: Vec<String> = (0..400)
        .map(|i| format!("files/{i:03}_{}.rs", "x".repeat(180)))
        .collect();
    std::fs::create_dir_all(root.join("files")).unwrap();
    for name in &names {
        std::fs::write(root.join(name), "old").unwrap();
    }
    let (paused_tx, paused_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let registration = json!({
        "registrations": [{
            "id": "watch",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": [{ "globPattern": "**/*.rs" }] }
        }]
    });
    let mut running = launch(&root, spec(), move |message, reply| {
        match message["method"].as_str() {
            Some("initialize") => reply.result(&message["id"], json!({ "capabilities": {} })),
            Some("initialized") => reply.request(
                json!("register"),
                "client/registerCapability",
                registration.clone(),
            ),
            Some("test/pause") => {
                let _ = paused_tx.send(());
                let _ = resume_rx.recv();
            }
            _ => {}
        }
    });
    wait(&running.received, "registration", |message| {
        message.get("id").and_then(Value::as_str) == Some("register")
    });
    running.watch_bursts(&root);

    running.trigger("test/pause");
    paused_rx
        .recv_timeout(WAIT)
        .expect("the scripted server stopped reading");
    for name in &names {
        std::fs::write(root.join(name), "changed body").unwrap();
    }
    running.wait_burst();
    std::fs::write(root.join("after.rs"), "new").unwrap();
    running.wait_burst();
    let _ = resume_tx.send(());
}

#[test]
fn absolute_string_patterns_in_the_workspace_are_used_relatively() {
    let (_dir, root) = project();
    let inside = root.join("**").join("*.rs");
    let outside = root.parent().unwrap().join("outside-*.rs");
    let running = start(
        &root,
        json!([
            { "globPattern": outside.to_string_lossy() },
            { "globPattern": inside.to_string_lossy() }
        ]),
    );
    std::fs::write(root.join("a.rs"), "x").unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(change_type(changes, "/a.rs"), CREATED);
}

#[cfg(windows)]
#[test]
fn windows_notifications_use_drive_file_uris() {
    let (_dir, root) = project();
    let running = start(&root, json!([{ "globPattern": "**/*.rs" }]));
    std::fs::write(root.join("a.rs"), "x").unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 1, "{changes:?}");
    let uri = changes[0]["uri"].as_str().unwrap();
    let rest = uri
        .strip_prefix("file:///")
        .unwrap_or_else(|| panic!("not a drive file URI: {uri}"));
    let bytes = rest.as_bytes();
    assert!(bytes[0].is_ascii_alphabetic(), "{uri}");
    assert_eq!(bytes[1], b':', "{uri}");
    assert_eq!(bytes[2], b'/', "{uri}");
    assert!(!uri.contains("?/"), "{uri}");
}

#[cfg(unix)]
#[test]
fn linked_project_roots_accept_both_forms_and_report_server_paths() {
    let real_dir = tempfile::tempdir().unwrap();
    let real = engine_fs::normalize_absolute_path(
        engine_fs::virtual_fs::canonicalize(real_dir.path()).unwrap(),
    );
    engine_fs::open_project_file_index(&real)
        .unwrap()
        .expect("a local project index");
    let link_dir = tempfile::tempdir().unwrap();
    let link = link_dir.path().join("project");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let link_pattern = link.join("link-only").join("**").join("*.rs");
    let real_pattern = real.join("real-only").join("**").join("*.rs");
    let registration = json!({
        "registrations": [{
            "id": "watch",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": {
                "watchers": [
                    { "globPattern": link_pattern.to_string_lossy() },
                    { "globPattern": real_pattern.to_string_lossy() }
                ]
            }
        }]
    });
    let mut running = launch(&link, spec(), move |message, reply| {
        match message["method"].as_str() {
            Some("initialize") => reply.result(&message["id"], json!({ "capabilities": {} })),
            Some("initialized") => reply.request(
                json!("register"),
                "client/registerCapability",
                registration.clone(),
            ),
            _ => {}
        }
    });
    wait(&running.received, "registration", |message| {
        message.get("id").and_then(Value::as_str) == Some("register")
    });
    running.watch_bursts(&real);

    std::fs::create_dir_all(link.join("link-only")).unwrap();
    std::fs::create_dir_all(link.join("real-only")).unwrap();
    std::fs::write(link.join("link-only/a.rs"), "a").unwrap();
    std::fs::write(link.join("real-only/b.rs"), "b").unwrap();
    running.wait_burst();
    let notification = running.notification();
    let changes = changes_of(&notification);
    assert_eq!(changes.len(), 2, "{changes:?}");
    let mut uris: Vec<&str> = changes
        .iter()
        .map(|change| change["uri"].as_str().unwrap())
        .collect();
    uris.sort();
    let mut expected = vec![
        path_to_uri(&link.join("link-only/a.rs")),
        path_to_uri(&link.join("real-only/b.rs")),
    ];
    expected.sort();
    assert_eq!(uris, expected);
}

fn opt_out_spec() -> &'static LanguageServerSpec {
    Box::leak(Box::new(LanguageServerSpec {
        id: "opt-out",
        display_name: "Opt-out",
        find: |_| None,
        locate: |_| Err(LocateError::new("not used")),
        roots: RootStrategy::ProjectRoot,
        initialization_options: |_| json!({}),
        configuration: |_, _| Value::Null,
        client_capabilities: || {
            json!({
                "workspace": {
                    "didChangeWatchedFiles": { "dynamicRegistration": false }
                }
            })
        },
        hooks: ServerHooks::DEFAULT,
        readiness: ReadinessRule::Immediate,
        max_indexing: Duration::from_secs(5),
        eager: false,
        commands: &[],
        prepare_workspace: None,
        installer: None,
        releases: None,
    }))
}

#[test]
fn a_spec_that_disables_dynamic_registration_sends_false() {
    let dir = tempfile::tempdir().unwrap();
    let root = engine_fs::normalize_absolute_path(
        engine_fs::virtual_fs::canonicalize(dir.path()).unwrap(),
    );
    let running = launch(&root, opt_out_spec(), |message, reply| {
        if message["method"] == "initialize" {
            reply.result(&message["id"], json!({ "capabilities": {} }));
        }
    });
    let initialize = wait(&running.received, "initialize", |message| {
        message["method"] == "initialize"
    });
    assert_eq!(
        initialize["params"]["capabilities"]["workspace"]["didChangeWatchedFiles"]
            ["dynamicRegistration"],
        false
    );
}
