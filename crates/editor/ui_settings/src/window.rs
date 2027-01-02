//! The two settings windows: Project Settings and Editor Settings. Each
//! wraps a [`SettingsScreen`] of its kind under a title bar.

use std::path::PathBuf;
use ui_common::menu::{OpenEditorSettingsPage, OpenProjectSettingsPage};

use gpui::{
    div, App, AppContext as _, Context, Entity, Global, IntoElement, ParentElement as _, Render,
    SharedString, Styled, WeakEntity, Window,
};
use ui::{v_flex, TitleBar};

use crate::components::SettingsScreen;
use crate::utils::model::WindowKind;

/// Parameters for opening a [`ProjectSettingsWindow`].
///
/// - `project_path: Some(path)` edits that project's settings.
/// - `None` falls back to the project loaded in `EngineContext`.
#[derive(Debug, Clone, Default)]
pub struct SettingsParams {
    pub project_path: Option<PathBuf>,
    /// The page to open on, by title (a plugin's name); the first page when
    /// `None` or not found.
    pub page: Option<String>,
}

impl SettingsParams {
    pub fn scoped(project_path: impl Into<PathBuf>) -> Self {
        Self {
            project_path: Some(project_path.into()),
            page: None,
        }
    }
}

/// The open Project Settings screen, so a request for a page reaches a
/// window that is already open.
#[derive(Default)]
struct OpenProjectScreen(Option<WeakEntity<SettingsScreen>>);

impl Global for OpenProjectScreen {}

/// The window's name in the question its close asks.
const PROJECT_NAME: &str = "Project Settings";
const EDITOR_NAME: &str = "Editor Settings";

/// Make every way of closing the window ask first while `screen` holds unsaved
/// changes, and tell the editor's quit about them.
fn guard_close(
    screen: &Entity<SettingsScreen>,
    name: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let reported = screen.downgrade();
    let saving = screen.downgrade();
    ui_common::close_hooks::report_savable(
        window,
        move |cx| {
            let screen = reported.upgrade()?;
            let screen = screen.read(cx);
            (screen.has_pending_changes || screen.is_typing()).then(|| SharedString::from(name))
        },
        move |window, cx| {
            saving
                .update(cx, |screen, cx| {
                    crate::handlers::save_then(screen, window, cx)
                })
                .unwrap_or_else(|_| gpui::Task::ready(Err("the window is gone".to_owned())))
        },
        cx,
    );
    // The platform's close. The title bar's button asks in `title_bar`.
    let guarded = screen.downgrade();
    window.on_window_should_close(cx, move |window, cx| may_close(&guarded, name, window, cx));
}

fn may_close(
    screen: &WeakEntity<SettingsScreen>,
    name: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    screen
        .update(cx, |screen, cx| screen.may_close(name.into(), window, cx))
        .unwrap_or(true)
}

fn title_bar(
    title: String,
    name: &'static str,
    screen: WeakEntity<SettingsScreen>,
) -> impl IntoElement {
    TitleBar::new()
        .on_close_window(move |_, window, cx| {
            if may_close(&screen, name, window, cx) {
                window.remove_window();
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .px_2()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(title),
        )
}

/// The settings screens that are open, of both windows.
pub(crate) fn open_screens(cx: &App) -> Vec<Entity<SettingsScreen>> {
    let project = cx
        .try_global::<OpenProjectScreen>()
        .and_then(|open| open.0.clone());
    let editor = cx
        .try_global::<OpenEditorScreen>()
        .and_then(|open| open.screen.clone());
    [project, editor]
        .iter()
        .flatten()
        .filter_map(WeakEntity::upgrade)
        .collect()
}

// ── Project Settings ─────────────────────────────────────────────────────────

pub struct ProjectSettingsWindow {
    screen: Entity<SettingsScreen>,
}

impl ProjectSettingsWindow {
    /// The project the window edits: the params' or the loaded one.
    fn resolve_project_path(params: &SettingsParams) -> Option<PathBuf> {
        if params.project_path.is_some() {
            return params.project_path.clone();
        }
        engine_state::EngineContext::global().and_then(|ctx| {
            ctx.store
                .get_or_init::<Option<engine_state::ProjectContext>>()
                .read()
                .as_ref()
                .map(|project| project.path.clone())
        })
    }

    pub fn new(params: SettingsParams, window: &mut Window, cx: &mut Context<Self>) -> Self {
        engine_state::register_default_settings();
        let project_path = Self::resolve_project_path(&params);
        let screen = cx.new(|cx| {
            SettingsScreen::new(
                WindowKind::Project,
                project_path,
                params.page.clone(),
                window,
                cx,
            )
        });
        cx.set_global(OpenProjectScreen(Some(screen.downgrade())));
        guard_close(&screen, PROJECT_NAME, window, cx);
        Self { screen }
    }

    /// Register the `"ProjectSettingsWindow"` opener in the
    /// [`window_manager::WindowRegistry`] (parameterised windows are not
    /// registered by `#[register_window]`). Call once at startup.
    pub fn init(cx: &mut App) {
        use ui_shell::PulsarWindowExt;
        <Self as PulsarWindowExt>::register(cx);
        EditorSettingsWindow::init(cx);
        cx.on_action(|action: &OpenProjectSettingsPage, cx| {
            let project = engine_state::get_project_path().map(PathBuf::from);
            Self::open_page(project, action.page.clone(), cx);
        });
        cx.on_action(|action: &OpenEditorSettingsPage, cx| {
            EditorSettingsWindow::open_page(&action.page, cx);
        });
    }

    /// Open the window for `project_path` (focusing it when it is open).
    pub fn open_scoped(project_path: Option<PathBuf>, cx: &mut App) {
        use ui_shell::PulsarWindowExt;
        Self::open(
            SettingsParams {
                project_path,
                page: None,
            },
            cx,
        );
    }

    /// Open the window on the page titled `page` (a plugin's name). An open
    /// window is focused and turns to that page.
    pub fn open_page(project_path: Option<PathBuf>, page: String, cx: &mut App) {
        use ui_shell::PulsarWindowExt;
        let open = cx
            .try_global::<OpenProjectScreen>()
            .and_then(|open| open.0.as_ref())
            .and_then(WeakEntity::upgrade);
        if let Some(screen) = open {
            screen.update(cx, |screen, cx| screen.show_page(&page, cx));
        }
        Self::open(
            SettingsParams {
                project_path,
                page: Some(page),
            },
            cx,
        );
    }
}

impl Render for ProjectSettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self
            .screen
            .read(cx)
            .project_path()
            .and_then(|p| p.file_name())
            .map(|name| name.to_string_lossy().to_string())
        {
            Some(name) => format!("{PROJECT_NAME} \u{b7} {name}"),
            None => PROJECT_NAME.to_string(),
        };
        v_flex()
            .size_full()
            .child(title_bar(title, PROJECT_NAME, self.screen.downgrade()))
            .child(div().flex_1().min_h_0().child(self.screen.clone()))
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for ProjectSettingsWindow {
    type Params = SettingsParams;

    fn window_name() -> &'static str {
        "ProjectSettingsWindow"
    }

    fn window_options(_: &SettingsParams) -> gpui::WindowOptions {
        window_manager::default_window_options(1200.0, 760.0)
    }

    fn build(params: SettingsParams, window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| ProjectSettingsWindow::new(params, window, cx))
    }
}

// ── Editor Settings ──────────────────────────────────────────────────────────

pub struct EditorSettingsWindow {
    screen: Entity<SettingsScreen>,
}

#[derive(Default)]
struct OpenEditorScreen {
    screen: Option<WeakEntity<SettingsScreen>>,
    requested_page: Option<String>,
}

impl Global for OpenEditorScreen {}

impl EditorSettingsWindow {
    /// Register the `"EditorSettingsWindow"` opener in the
    /// [`window_manager::WindowRegistry`]. Call once at startup.
    pub fn init(cx: &mut App) {
        use ui_shell::PulsarWindowExt;
        <Self as PulsarWindowExt>::register(cx);
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        engine_state::register_default_settings();
        let page = cx
            .try_global::<OpenEditorScreen>()
            .and_then(|state| state.requested_page.clone());
        let screen = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, page, window, cx));
        cx.set_global(OpenEditorScreen {
            screen: Some(screen.downgrade()),
            requested_page: None,
        });
        guard_close(&screen, EDITOR_NAME, window, cx);
        Self { screen }
    }

    pub fn open_page(page: &str, cx: &mut App) {
        use ui_shell::PulsarWindowExt;
        let screen = cx
            .try_global::<OpenEditorScreen>()
            .and_then(|state| state.screen.as_ref())
            .and_then(WeakEntity::upgrade);
        if let Some(screen) = screen {
            screen.update(cx, |screen, cx| screen.show_page(page, cx));
        } else {
            cx.set_global(OpenEditorScreen {
                screen: None,
                requested_page: Some(page.to_owned()),
            });
        }
        Self::open((), cx);
    }
}

impl Render for EditorSettingsWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(title_bar(
                EDITOR_NAME.to_string(),
                EDITOR_NAME,
                self.screen.downgrade(),
            ))
            .child(div().flex_1().min_h_0().child(self.screen.clone()))
    }
}

impl window_manager::PulsarWindow for EditorSettingsWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "EditorSettingsWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1100.0, 720.0)
    }

    fn build(_: (), window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| EditorSettingsWindow::new(window, cx))
    }
}
