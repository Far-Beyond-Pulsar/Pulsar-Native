use super::*;

// ---- a managed install is offered, never run on its own ----------------

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static INSTALLS: AtomicUsize = AtomicUsize::new(0);
static INSTALL_FAILS: AtomicBool = AtomicBool::new(true);

static INSTALLER: pulsar_language::ServerInstaller = pulsar_language::ServerInstaller {
    label: "Install the installable server",
    describe: || "Downloads the installable server".to_string(),
    install: |ctx| {
        ctx.report("Downloading the installable server...");
        INSTALLS.fetch_add(1, Ordering::SeqCst);
        if INSTALL_FAILS.load(Ordering::SeqCst) {
            Err(LocateError::new("the network is offline"))
        } else {
            Ok(())
        }
    },
};

static INSTALLABLE: pulsar_language::LanguageServerSpec = pulsar_language::LanguageServerSpec {
    id: "installable-server",
    display_name: "Installable server",
    find: |ctx| {
        let executable = ctx.project_root.join("installed");
        executable.is_file().then(|| ServerCommand::new(executable))
    },
    locate: |_: &LocateContext| -> Result<ServerCommand, LocateError> {
        Err(LocateError::missing(
            "The installable server is not installed.",
        ))
    },
    roots: RootStrategy::NearestMarker(&["workspace.ins"]),
    initialization_options: |_: &ServerContext| serde_json::Value::Null,
    configuration: |_: &ServerContext, _: &str| serde_json::Value::Null,
    client_capabilities: || serde_json::Value::Null,
    hooks: ServerHooks::DEFAULT,
    readiness: ReadinessRule::Immediate,
    max_indexing: std::time::Duration::from_secs(1),
    eager: false,
    commands: &[],
    prepare_workspace: None,
    installer: Some(&INSTALLER),
    releases: None,
};

const INSTALLABLE_LANGUAGE: Language = Language {
    origin: pulsar_plugins::engine_origin!(),
    id: "installable-lang",
    display_name: "Installable language",
    file_extensions: &["ins"],
    language_ids: &[],
    highlight_id: "",
    class_markers: &["source.ins"],
    config_files: &[],
    compiler: None,
    server: Some(&INSTALLABLE),
};

pulsar_plugins::inventory::submit! { INSTALLABLE_LANGUAGE }

#[gpui::test]
fn a_class_offers_install_before_open_and_still_starts_on_first_file(
    cx: &mut gpui::TestAppContext,
) {
    let project = temp_project("class_install");
    let classes = project.join("classes");
    let dir = classes.join("Door");
    let file = dir.join("source.ins");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(classes.join("workspace.ins"), "").unwrap();
    let service = cx.new(LanguageServers::new);
    let server = service.update(cx, |service, cx| {
        service.set_project(project.clone(), cx);
        let mut empty = service.class_server_scan(cx).unwrap();
        empty.observe(&INSTALLABLE_LANGUAGE, &dir);
        service.apply_class_scan(empty, cx);
        assert!(service.servers().is_empty(), "no marker yet");

        std::fs::write(&file, "").unwrap();
        let mut scan = service.class_server_scan(cx).unwrap();
        scan.observe(&INSTALLABLE_LANGUAGE, &dir);
        scan.observe(&INSTALLABLE_LANGUAGE, &dir);
        service.apply_class_scan(scan, cx);
        assert_eq!(service.servers().len(), 1);
        let server = service.existing_server_for(&file, cx).unwrap();
        assert_eq!(server.read(cx).root(), classes);
        assert!(matches!(server.read(cx).status(), ServerStatus::Missing(_)));
        assert!(server.read(cx).installer().is_some());
        assert!(server.read(cx).task_id().is_none());
        assert!(!server.read(cx).is_installing());
        assert!(server.read(cx).stale_discovery(&ServerSettings {
            enabled: false,
            ..Default::default()
        }));
        assert!(server.read(cx).stale_discovery(&ServerSettings {
            path: Some(project.join("custom")),
            ..Default::default()
        }));
        let gone = service.class_server_scan(cx).unwrap();
        service.apply_class_scan(gone, cx);
        assert!(service.servers().is_empty(), "the last class disappeared");
        let mut again = service.class_server_scan(cx).unwrap();
        again.observe(&INSTALLABLE_LANGUAGE, &dir);
        service.apply_class_scan(again, cx);
        let server = service.existing_server_for(&file, cx).unwrap();
        // Simulate a probe made with a path that changed before the first open.
        server.update(cx, |server, _| {
            server.apply_settings(ServerSettings {
                path: Some(project.join("old-path")),
                ..Default::default()
            })
        });
        let opened = service.server_for(&file, cx).unwrap();
        assert_eq!(opened.entity_id(), server.entity_id());
        assert!(opened.read(cx).settings().path.is_none());
        server
    });
    wait_until(cx, "the first file's launch attempt", |cx| {
        server.read_with(cx, |server, _| {
            matches!(server.status(), ServerStatus::Missing(m) if m == "The installable server is not installed.")
        })
    });
    let _ = std::fs::remove_dir_all(&project);
}

#[gpui::test]
fn discovery_leaves_installed_servers_idle_and_ignores_stale_results(
    cx: &mut gpui::TestAppContext,
) {
    let project = temp_project("class_installed");
    std::fs::write(project.join("installed"), "").unwrap();
    std::fs::write(project.join("source.ins"), "").unwrap();
    let service = cx.new(LanguageServers::new);
    service.update(cx, |service, cx| {
        service.set_project(project.clone(), cx);
        let mut scan = service.class_server_scan(cx).unwrap();
        let mut late = service.class_server_scan(cx).unwrap();
        let mut stale = service.class_server_scan(cx).unwrap();
        for discovery in [&mut scan, &mut late, &mut stale] {
            discovery.observe(&INSTALLABLE_LANGUAGE, &project);
        }
        service.apply_class_scan(scan, cx);
        let server = service.servers()[0].clone();
        assert_eq!(server.read(cx).status(), &ServerStatus::Idle);
        assert!(server.read(cx).task_id().is_none());
        server.update(cx, |server, cx| server.stop(StopReason::Requested, cx));
        service.apply_class_scan(late, cx);
        assert_eq!(service.servers().len(), 1);
        assert_eq!(server.read(cx).status(), &ServerStatus::Stopped);
        service.set_project(project.join("another-project"), cx);
        service.apply_class_scan(stale, cx);
        assert!(service.servers().is_empty());
    });
    let _ = std::fs::remove_dir_all(&project);
}

pub(super) fn wait_until(
    cx: &mut gpui::TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut gpui::TestAppContext) -> bool,
) {
    cx.executor().allow_parking();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A server that is not installed is a Missing status with the spec's
/// words (and an error event for the toast). Starting it again never runs
/// the install: only the person's explicit action does, as a task, and a
/// failed install is reported and offered again.
#[gpui::test]
fn a_missing_server_offers_its_install_and_runs_it_only_when_asked(cx: &mut gpui::TestAppContext) {
    let project = temp_project("install");
    let service = cx.new(LanguageServers::new);
    let server = service.update(cx, |service, cx| {
        service.project_root = Some(project.clone());
        service.ensure_server(
            &INSTALLABLE_LANGUAGE,
            &INSTALLABLE,
            project.clone(),
            ServerSettings::default(),
            cx,
        )
    });
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&server, move |_, event: &ServerEvent, _| {
            seen.borrow_mut().push(event.clone())
        })
    });
    let status =
        |cx: &mut gpui::TestAppContext| server.read_with(cx, |server, _| server.status().clone());

    INSTALLS.store(0, Ordering::SeqCst);
    INSTALL_FAILS.store(true, Ordering::SeqCst);
    server.update(cx, |server, cx| server.start(cx));
    wait_until(cx, "the missing status", |cx| {
        matches!(status(cx), ServerStatus::Missing(_))
    });
    assert_eq!(
        status(cx),
        ServerStatus::Missing("The installable server is not installed.".into())
    );
    assert!(events
        .borrow()
        .iter()
        .any(|event| matches!(event, ServerEvent::Error(m) if m.contains("not installed"))));
    assert_eq!(
        INSTALLS.load(Ordering::SeqCst),
        0,
        "starting never installs"
    );
    assert!(server.read_with(cx, |server, _| server.installer().is_some()));
    assert!(server.read_with(cx, |server, _| server.install_failure().is_none()));

    // The person chooses Install; it fails: reported, and offered again.
    service.update(cx, |service, cx| {
        service.install(&server.read(cx).id().clone(), cx)
    });
    wait_until(
        cx,
        "the failed install",
        |cx| matches!(status(cx), ServerStatus::Missing(m) if m.contains("The install of Installable server failed")),
    );
    let ServerStatus::Missing(message) = status(cx) else {
        unreachable!()
    };
    assert!(message.contains("the network is offline"), "{message}");
    assert_eq!(
        server.read_with(cx, |server, _| server.install_failure().map(str::to_owned)),
        Some(message.clone())
    );
    assert_eq!(INSTALLS.load(Ordering::SeqCst), 1);

    // It works the second time: the server is started afterwards (here it
    // is still not located, so it is missing again, but the install ran).
    INSTALL_FAILS.store(false, Ordering::SeqCst);
    service.update(cx, |service, cx| {
        service.install(&server.read(cx).id().clone(), cx)
    });
    wait_until(cx, "the second install", |_| {
        INSTALLS.load(Ordering::SeqCst) == 2
    });
    wait_until(
        cx,
        "the start after the install",
        |cx| matches!(status(cx), ServerStatus::Missing(m) if m == "The installable server is not installed."),
    );
    assert_eq!(INSTALLS.load(Ordering::SeqCst), 2);
    assert!(server.read_with(cx, |server, _| server.install_failure().is_none()));
    // Disable before the successful result can reach the UI thread.
    server.update(cx, |server, cx| {
        server.install(cx);
        assert!(server.is_installing());
        server.stop(StopReason::Disabled, cx);
        assert!(!server.is_installing());
    });
    wait_until(cx, "the cancelled install worker", |_| {
        INSTALLS.load(Ordering::SeqCst) == 3
    });
    cx.run_until_parked();
    assert_eq!(status(cx), ServerStatus::Stopped);
    let _ = std::fs::remove_dir_all(&project);
}
