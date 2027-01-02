use super::install::wait_until;
use super::*;

// ---- a server downloaded from its releases -----------------------------

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

use pulsar_language::managed::{Download, Platform, ReleaseSource, Store};
use pulsar_language::spec::{
    LocateContext, LocateError, ReadinessRule, RootStrategy, ServerCommand, ServerContext,
    ServerHooks,
};

static SOURCE: LazyLock<ReleaseSource> = LazyLock::new(|| ReleaseSource {
    name: "released-server".into(),
    program: "released-server".into(),
    env: Default::default(),
    download: Download {
        pin: None,
        github: "owner/repo".into(),
        asset: "released-server-{target}".into(),
        ..Download::default()
    },
});

static LOCATES: AtomicUsize = AtomicUsize::new(0);

static RELEASED: pulsar_language::LanguageServerSpec = pulsar_language::LanguageServerSpec {
    id: "released-server",
    display_name: "Released server",
    find: |_: &LocateContext| None,
    locate: |_: &LocateContext| -> Result<ServerCommand, LocateError> {
        LOCATES.fetch_add(1, Ordering::SeqCst);
        Err(LocateError::missing(
            "The released server is not installed.",
        ))
    },
    roots: RootStrategy::NearestMarker(&["workspace.rel"]),
    initialization_options: |_: &ServerContext| serde_json::Value::Null,
    configuration: |_: &ServerContext, _: &str| serde_json::Value::Null,
    client_capabilities: || serde_json::Value::Null,
    hooks: ServerHooks::DEFAULT,
    readiness: ReadinessRule::Immediate,
    max_indexing: std::time::Duration::from_secs(1),
    eager: false,
    commands: &[],
    prepare_workspace: None,
    installer: None,
    releases: Some(|| &SOURCE),
};

const RELEASED_LANGUAGE: Language = Language {
    origin: pulsar_plugins::engine_origin!(),
    id: "released-lang",
    display_name: "Released language",
    file_extensions: &["rel"],
    language_ids: &[],
    highlight_id: "",
    class_markers: &[],
    config_files: &[],
    compiler: None,
    server: Some(&RELEASED),
};

pulsar_plugins::inventory::submit! { RELEASED_LANGUAGE }

const PROGRAM: &[u8] = b"a released program";

#[gpui::test]
fn two_roots_share_one_download_that_a_restart_does_not_stop(cx: &mut gpui::TestAppContext) {
    let project = temp_project("released");
    let tools = project.join("tools");
    let downloads = Arc::new(AtomicUsize::new(0));
    // Each download waits here to be told whether it works.
    let (release_gate, gate) = flume::unbounded::<bool>();
    let fetch = {
        let downloads = downloads.clone();
        move |url: &str, _: &mut dyn FnMut(u64)| {
            if url.starts_with("https://api.github.com/") {
                let releases = serde_json::json!([{
                    "tag_name": "v1.0.0",
                    "published_at": "2000-01-01T00:00:00Z",
                    "assets": [{
                        "name": "released-server-test-target",
                        "size": PROGRAM.len(),
                        "digest": format!("sha256:{}", pulsar_download::sha256_hex(PROGRAM)),
                        "browser_download_url":
                            "https://github.com/owner/repo/releases/download/v1.0.0/x",
                    }],
                }]);
                return Ok(releases.to_string().into_bytes());
            }
            downloads.fetch_add(1, Ordering::SeqCst);
            if gate.recv().expect("the test releases the download") {
                Ok(PROGRAM.to_vec())
            } else {
                Err(pulsar_download::FetchError::Status(404))
            }
        }
    };
    let service = cx.new(LanguageServers::new);
    let servers = service.update(cx, |service, cx| {
        service.releases.host.store = Store::new(tools.clone());
        service.releases.host.fetch = Arc::new(fetch);
        service.releases.host.probe =
            Arc::new(|_: &std::path::Path, _: &std::collections::BTreeMap<String, String>| Ok(()));
        service.releases.host.platform = Some(Platform {
            target: "test-target",
            os: "linux",
        });
        service.project_root = Some(project.clone());
        ["one", "two"].map(|name| {
            let server = service.ensure_server(
                &RELEASED_LANGUAGE,
                &RELEASED,
                project.join(name),
                ServerSettings::default(),
                cx,
            );
            server.update(cx, |server, cx| server.start(cx));
            server
        })
    });
    wait_until(cx, "both servers to be missing", |cx| {
        servers.iter().all(|server| {
            server.read_with(cx, |server, _| {
                matches!(server.status(), ServerStatus::Missing(_))
            })
        })
    });
    let view = |cx: &mut gpui::TestAppContext| {
        let server = servers[0].clone();
        service.read_with(cx, |service, cx| service.release_view(server.read(cx)))
    };
    service.update(cx, |service, cx| service.check_releases(cx));
    wait_until(cx, "the offer", |cx| {
        view(cx).is_some_and(|view| view.offer.is_some())
    });
    assert_eq!(downloads.load(Ordering::SeqCst), 0, "nothing unasked");
    let offer = view(cx).unwrap().offer.unwrap();

    service.update(cx, |service, cx| {
        service.download("released-server", offer.clone(), cx);
    });
    release_gate.send(false).unwrap();
    wait_until(cx, "the failure", |cx| {
        view(cx).is_some_and(|view| view.failure.is_some())
    });
    assert_eq!(
        view(cx).unwrap().offer.as_ref(),
        Some(&offer),
        "it can be tried again"
    );
    let located = LOCATES.load(Ordering::SeqCst);

    service.update(cx, |service, cx| {
        service.download("released-server", offer.clone(), cx);
        service.download("released-server", offer, cx);
        let id = servers[0].read(cx).id().clone();
        service.restart(&id, cx);
    });
    wait_until(cx, "the restart", |_| {
        LOCATES.load(Ordering::SeqCst) == located + 1
    });
    wait_until(cx, "the restarted server to be missing", |cx| {
        servers[0].read_with(cx, |server, _| {
            matches!(server.status(), ServerStatus::Missing(_))
        })
    });
    release_gate.send(true).unwrap();
    wait_until(cx, "both servers to start after the download", |_| {
        LOCATES.load(Ordering::SeqCst) == located + 3
    });
    assert_eq!(
        downloads.load(Ordering::SeqCst),
        2,
        "the failed one and one more"
    );
    let done = view(cx).unwrap();
    assert_eq!(done.offer, None);
    assert_eq!(done.failure, None);
    assert!(done.removable);
    let _ = std::fs::remove_dir_all(&project);
}
