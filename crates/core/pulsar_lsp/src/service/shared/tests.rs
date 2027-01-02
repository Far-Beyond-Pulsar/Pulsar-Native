//! One service per project root, alive as long as a window holds it. Every
//! test has a root of its own; none exists on disk.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{TestAppContext, WeakEntity};
use pulsar_language::settings::ServerSettings;
use pulsar_language::spec::{
    LocateContext, LocateError, ReadinessRule, RootStrategy, ServerCommand, ServerContext,
    ServerHooks,
};
use pulsar_language::{Language, LanguageServerSpec};
use serde_json::{json, Value};

use super::LanguageServers;
use crate::server::LanguageServer;
use crate::session::ServerStatus;
use crate::testing::{scripted_server, ScriptedServer};

static SPEC: LanguageServerSpec = LanguageServerSpec {
    id: "shared-server",
    display_name: "Shared server",
    find: |_: &LocateContext| None,
    locate: |_: &LocateContext| -> Result<ServerCommand, LocateError> {
        Err(LocateError::new("this server is only ever attached"))
    },
    roots: RootStrategy::ProjectRoot,
    initialization_options: |_: &ServerContext| Value::Null,
    configuration: |_: &ServerContext, _: &str| Value::Null,
    client_capabilities: || Value::Null,
    hooks: ServerHooks::DEFAULT,
    readiness: ReadinessRule::Immediate,
    max_indexing: Duration::from_secs(1),
    eager: false,
    commands: &[],
    prepare_workspace: None,
    installer: None,
    releases: None,
};

/// Not in the registry: the tests hand it to the service themselves.
static LANGUAGE: Language = Language {
    origin: pulsar_plugins::engine_origin!(),
    id: "shared-lang",
    display_name: "Shared language",
    file_extensions: &["shl"],
    language_ids: &[],
    highlight_id: "",
    class_markers: &[],
    config_files: &[],
    compiler: None,
    server: Some(&SPEC),
};

fn project(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("pulsar_lsp_shared_{label}_{}", std::process::id()))
}

/// Waits for the server's threads. The clock stands still, so no timer of the
/// service or of the server runs.
fn wait_until_ready(cx: &mut TestAppContext, server: &WeakEntity<LanguageServer>) {
    cx.executor().allow_parking();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if status(cx, server) == Some(ServerStatus::Ready) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the server"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `None` once the server is gone.
fn status(cx: &mut TestAppContext, server: &WeakEntity<LanguageServer>) -> Option<ServerStatus> {
    server
        .read_with(cx, |server, _| server.status().clone())
        .ok()
}

#[gpui::test]
fn windows_of_one_project_share_a_service_and_other_projects_have_their_own(
    cx: &mut TestAppContext,
) {
    let (one, other) = (project("one"), project("other"));
    cx.update(|cx| {
        let first = LanguageServers::shared(Some(&one), cx);
        let second = LanguageServers::shared(Some(&one), cx);
        let elsewhere = LanguageServers::shared(Some(&other), cx);
        assert_eq!(first, second);
        assert_ne!(first, elsewhere);
        assert_eq!(first.read(cx).project_root(), Some(one.as_path()));
        assert_eq!(elsewhere.read(cx).project_root(), Some(other.as_path()));
    });
}

#[gpui::test]
fn without_a_project_every_caller_has_a_service_of_its_own(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let first = LanguageServers::shared(None, cx);
        let second = LanguageServers::shared(None, cx);
        assert_ne!(first, second);
        assert_eq!(first.read(cx).project_root(), None);
    });
}

#[gpui::test]
fn a_server_runs_until_the_last_window_of_its_project_closes(cx: &mut TestAppContext) {
    let root = project("closing");
    let first = cx.update(|cx| LanguageServers::shared(Some(&root), cx));
    let second = cx.update(|cx| LanguageServers::shared(Some(&root), cx));

    let ScriptedServer { reader, writer, .. } = scripted_server(|message, reply| {
        if message["method"] == "initialize" {
            reply.result(&message["id"], json!({ "capabilities": {} }));
        }
    });
    // Started through the window that closes first.
    let server = first.update(cx, |service, cx| {
        let server = service.ensure_server(
            &LANGUAGE,
            &SPEC,
            root.clone(),
            ServerSettings::default(),
            cx,
        );
        server.update(cx, |server, cx| server.attach(reader, writer, cx));
        server.downgrade()
    });
    wait_until_ready(cx, &server);

    // Dropped inside an update: entities are released when one ends.
    cx.update(|_| drop(first));
    cx.run_until_parked();
    assert_eq!(
        status(cx, &server),
        Some(ServerStatus::Ready),
        "the other window still has the project open"
    );
    assert_eq!(
        second.read_with(cx, |service, _| service.servers().len()),
        1
    );

    cx.update(|_| drop(second));
    cx.run_until_parked();
    // The weak handle tells: closing a connection leaves its pipe open, so
    // the script sees no end of the stream.
    assert_eq!(status(cx, &server), None, "the last window closed");

    let reopened = cx.update(|cx| LanguageServers::shared(Some(&root), cx));
    assert!(
        reopened.read_with(cx, |service, _| service.servers().is_empty()),
        "a project opened again starts with a new service"
    );
}
