//! Window tests of the Extensions viewer: its questions are drawn in its own
//! window, and cancelling one runs nothing.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    point, px, size, AppContext as _, Bounds, Modifiers, TestAppContext, VisualTestContext,
    WindowBounds, WindowOptions,
};
use pulsar_language::spec::{
    LocateContext, LocateError, ReadinessRule, RootStrategy, ServerCommand, ServerContext,
    ServerHooks, ServerInstaller,
};
use pulsar_language::{Language, LanguageServerSpec};
use pulsar_lsp::ServerStatus;
use serde_json::Value;
use ui::ContextModal as _;

use super::PluginManagerWindow;

const ORIGIN: &str = "test_install_plugin";
const PLUGIN_ID: &str = "test.install";
static INSTALLS: AtomicUsize = AtomicUsize::new(0);

static INSTALLER: ServerInstaller = ServerInstaller {
    label: "Install the test server",
    describe: || "Downloads the test server.".into(),
    install: |_| {
        INSTALLS.fetch_add(1, Ordering::SeqCst);
        Ok(())
    },
};

static SPEC: LanguageServerSpec = LanguageServerSpec {
    id: "install-test-server",
    display_name: "Install test server",
    find: |_: &LocateContext| None,
    locate: |_: &LocateContext| -> Result<ServerCommand, LocateError> {
        Err(LocateError::missing(
            "The install test server is not installed.",
        ))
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
    installer: Some(&INSTALLER),
    releases: None,
};

const LANGUAGE: Language = Language {
    origin: ORIGIN,
    id: "install-test-lang",
    display_name: "Install test language",
    file_extensions: &["instt"],
    language_ids: &[],
    highlight_id: "",
    class_markers: &[],
    config_files: &[],
    compiler: None,
    server: Some(&SPEC),
};

const DESCRIPTOR: &str = r#"
id = "test.install"
name = "Install test"
root = "test_install_plugin"
"#;

const PLUGIN: pulsar_plugins::InstalledPlugin = pulsar_plugins::InstalledPlugin {
    descriptor: DESCRIPTOR,
    root: ORIGIN,
    build: None,
    cargo: pulsar_plugins::InstalledCargo::EMPTY,
};

pulsar_plugins::inventory::submit! { LANGUAGE }
pulsar_plugins::inventory::submit! { PLUGIN }

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
}

fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn pressing_install_shows_the_question_and_cancel_installs_nothing(cx: &mut TestAppContext) {
    engine_state::EngineContext::new().set_global();
    engine_state::register_default_settings();
    let project = tempfile::tempdir().expect("a temporary project");
    let file = project.path().join("main.instt");
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    INSTALLS.store(0, Ordering::SeqCst);
    cx.update(|cx| {
        ui::init(cx);
        ui::themes::init(cx);
    });
    cx.executor().allow_parking();

    // The project's missing language server, with its managed install on offer.
    let servers = cx.update(|cx| pulsar_lsp::LanguageServers::shared(Some(project.path()), cx));
    let server = cx
        .update(|cx| servers.update(cx, |servers, cx| servers.server_for(&file, cx)))
        .expect("the test server");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        let status = server.read_with(cx, |server, _| server.status().clone());
        if matches!(status, ServerStatus::Missing(_)) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the missing server: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    let mut view = None;
    let window = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(1140.), px(800.)),
            ))),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let manager = cx.new(|cx| PluginManagerWindow::new_global(window, cx));
            view = Some(manager.clone());
            cx.new(|cx| ui::Root::new(manager.into(), window, cx))
        })
        .expect("the Extensions window")
    });
    let view = view.expect("the Extensions view");
    let mut visual = VisualTestContext::from_window(window.into(), cx);

    wait_for(&mut visual, "the plugin's page", |visual| {
        view.read_with(visual, |view, _| view.model.entry(PLUGIN_ID).is_some())
    });
    view.update(&mut visual, |view, cx| {
        view.select(Some(PLUGIN_ID.to_owned()), cx)
    });
    draw(&mut visual);

    let install = visual
        .debug_bounds("plugin-install-test.install")
        .expect("the Install button");
    visual.simulate_click(install.center(), Modifiers::none());
    draw(&mut visual);

    assert!(
        visual.update(|window, cx| window.has_active_modal(cx)),
        "the Install button asks the question"
    );
    assert_eq!(INSTALLS.load(Ordering::SeqCst), 0, "nothing before yes");

    visual.simulate_keystrokes("escape");
    draw(&mut visual);
    assert!(!visual.update(|window, cx| window.has_active_modal(cx)));
    assert_eq!(
        INSTALLS.load(Ordering::SeqCst),
        0,
        "cancelling the question installs nothing"
    );
}
