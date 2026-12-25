//! What an optional editor tool adds to the editor shell, so the shell names
//! no tool: a status-bar button and a Tools menu entry
//! that open its window, an item in the title bar, an entry in the account
//! menu, and work when a project opens. The tool's crate
//! submits the registrations; the editor binary links the tools it ships
//! (git, the flamegraph, Mission Control, Fab search), and `ui_core` and the
//! loading screen read them here.
//!
//! How others do it: another engine's editor modules extend the level editor's
//! toolbar and menus through `UToolMenus` from their own `StartupModule`;
//! VS Code contributes status-bar items and commands from an extension's
//! manifest. Ours is the same idea through the registrations every plugin
//! uses (`pulsar_plugins::registration!`), so the catalog lists the tools'
//! contributions too.

use std::path::Path;

use gpui::{AnyView, App, Window};

/// An optional tool's button in the status bar, which opens its window.
pub struct EditorToolRegistration {
    /// The submitting package (`pulsar_plugins::engine_origin!()` for the
    /// engine's tools, `origin!()` for a plugin's).
    pub origin: &'static str,
    /// Stable id (`tool.flamegraph`).
    pub id: &'static str,
    /// The button's tooltip (the tool's own translation).
    pub label: fn() -> String,
    pub icon: ui::IconName,
    /// Buttons are drawn in this order, then by id.
    pub order: i32,
    /// Open (or focus) the tool's window.
    pub open: fn(&mut Window, &mut App),
    /// Whether the tool is open now (the button is highlighted).
    pub is_open: Option<fn(&App) -> bool>,
    /// Run once when the editor starts (the tool's parameterised windows,
    /// its background tasks).
    pub init: Option<fn(&mut App)>,
}

impl pulsar_plugins::Contribution for EditorToolRegistration {
    const CATEGORY: &'static str = "editor.tool";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        (self.label)()
    }
}

pulsar_plugins::registration!(EditorToolRegistration);

/// Every enabled tool, in button order.
pub fn editor_tools() -> Vec<&'static EditorToolRegistration> {
    let mut tools: Vec<_> = pulsar_plugins::registered::<EditorToolRegistration>().collect();
    tools.sort_by_key(|tool| (tool.order, tool.id));
    tools
}

/// A view of one editor task's log, for a window that shows a task's output
/// (the build dashboard) without naming the tool that draws it. Mission
/// Control (`ui_log_viewer`) submits one; without it there is no log view.
pub struct TaskLogViewRegistration {
    /// The submitting package.
    pub origin: &'static str,
    /// Stable id (`tool.mission_control.task_log`).
    pub id: &'static str,
    /// A live view of `log` (it follows the task's new lines).
    pub view: fn(std::sync::Arc<editor_task_queue::TaskLog>, &mut App) -> AnyView,
}

impl pulsar_plugins::Contribution for TaskLogViewRegistration {
    const CATEGORY: &'static str = "editor.task_log_view";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }
}

pulsar_plugins::registration!(TaskLogViewRegistration);

/// A live view of `log` from the first enabled task log view (by id), or
/// `None` when no tool provides one.
pub fn task_log_view(
    log: std::sync::Arc<editor_task_queue::TaskLog>,
    cx: &mut App,
) -> Option<AnyView> {
    let registration = pulsar_plugins::registered::<TaskLogViewRegistration>()
        .min_by_key(|registration| registration.id)?;
    Some((registration.view)(log, cx))
}

/// A view of every editor task (running and finished), for the sidebar's Tasks
/// pane. Mission Control (`ui_log_viewer`) submits one; without it the pane
/// says that nothing shows tasks.
pub struct TasksViewRegistration {
    /// The submitting package.
    pub origin: &'static str,
    /// Stable id (`tool.mission_control.tasks`).
    pub id: &'static str,
    /// The view, embedded: without a window's own controls.
    pub view: fn(&mut Window, &mut App) -> AnyView,
}

impl pulsar_plugins::Contribution for TasksViewRegistration {
    const CATEGORY: &'static str = "editor.tasks_view";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }
}

pulsar_plugins::registration!(TasksViewRegistration);

/// The tasks view of the first enabled tool that provides one (by id).
pub fn tasks_view(window: &mut Window, cx: &mut App) -> Option<AnyView> {
    let registration = pulsar_plugins::registered::<TasksViewRegistration>()
        .min_by_key(|registration| registration.id)?;
    Some((registration.view)(window, cx))
}

/// Initialize every enabled tool (once, when the editor starts).
pub fn init_editor_tools(cx: &mut App) {
    for tool in editor_tools() {
        if let Some(init) = tool.init {
            init(cx);
        }
    }
}

/// An item a tool shows in the window's title bar for the open project (the
/// git tool's sync state).
pub struct TitleBarItemRegistration {
    /// The submitting package.
    pub origin: &'static str,
    /// Stable id (`git.sync_state`).
    pub id: &'static str,
    /// Items are drawn in this order, then by id.
    pub order: i32,
    /// The item for the project at the path (`None`: no project open).
    pub build: fn(project: Option<&Path>, window: &mut Window, cx: &mut App) -> AnyView,
}

impl pulsar_plugins::Contribution for TitleBarItemRegistration {
    const CATEGORY: &'static str = "editor.title_bar_item";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }
}

pulsar_plugins::registration!(TitleBarItemRegistration);

/// Every enabled title-bar item, in order.
pub fn title_bar_items() -> Vec<&'static TitleBarItemRegistration> {
    let mut items: Vec<_> = pulsar_plugins::registered::<TitleBarItemRegistration>().collect();
    items.sort_by_key(|item| (item.order, item.id));
    items
}

/// An item a tool shows at the right end of the status bar, in every tab (the
/// Reload Code button).
pub struct StatusBarItemRegistration {
    /// The submitting package.
    pub origin: &'static str,
    /// Stable id (`live_edit.reload_code`).
    pub id: &'static str,
    /// Items are drawn in this order, then by id.
    pub order: i32,
    /// The item's view, built once for a window. It draws nothing when it has
    /// nothing to show.
    pub build: fn(&mut App) -> AnyView,
}

impl pulsar_plugins::Contribution for StatusBarItemRegistration {
    const CATEGORY: &'static str = "editor.status_bar_item";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }
}

pulsar_plugins::registration!(StatusBarItemRegistration);

/// Every enabled status-bar item, in order.
pub fn status_bar_items() -> Vec<&'static StatusBarItemRegistration> {
    let mut items: Vec<_> = pulsar_plugins::registered::<StatusBarItemRegistration>().collect();
    items.sort_by_key(|item| (item.order, item.id));
    items
}

/// Work a tool does while the editor opens a project, shown as a step of the
/// loading screen (the git tool syncs the project's configured hooks).
pub struct ProjectOpenedRegistration {
    /// The submitting package.
    pub origin: &'static str,
    /// Stable id (`git.hooks`).
    pub id: &'static str,
    /// The step's label on the loading screen.
    pub label: fn() -> String,
    /// Run on the loading worker for the project at the path; returns what
    /// the step did, for the loading screen's detail line.
    pub run: fn(project: &Path) -> String,
}

impl pulsar_plugins::Contribution for ProjectOpenedRegistration {
    const CATEGORY: &'static str = "editor.project_opened";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        (self.label)()
    }
}

pulsar_plugins::registration!(ProjectOpenedRegistration);

/// Every enabled project-opened step, by id.
pub fn project_opened_steps() -> Vec<&'static ProjectOpenedRegistration> {
    let mut steps: Vec<_> = pulsar_plugins::registered::<ProjectOpenedRegistration>().collect();
    steps.sort_by_key(|step| step.id);
    steps
}

/// An entry a tool adds to the account menu (the profile dropdown), under
/// its own section (the git tool's settings).
pub struct AccountMenuItemRegistration {
    /// The submitting package.
    pub origin: &'static str,
    /// Stable id (`git.settings`).
    pub id: &'static str,
    /// The section heading it is listed under.
    pub section: fn() -> String,
    pub label: fn() -> String,
    pub icon: ui::IconName,
    /// What the entry opens.
    pub open: fn(&mut Window, &mut App),
}

impl pulsar_plugins::Contribution for AccountMenuItemRegistration {
    const CATEGORY: &'static str = "editor.account_menu_item";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        (self.label)()
    }
}

pulsar_plugins::registration!(AccountMenuItemRegistration);

/// Every enabled account-menu entry, by id.
pub fn account_menu_items() -> Vec<&'static AccountMenuItemRegistration> {
    let mut items: Vec<_> = pulsar_plugins::registered::<AccountMenuItemRegistration>().collect();
    items.sort_by_key(|item| item.id);
    items
}

/// The account menu's entries as the shared dropdown (`ui_shell`) takes
/// them: the registered ones, enabled by the project's plugins.
pub fn account_menu_entries() -> Vec<crate::AccountMenuItem> {
    account_menu_items()
        .into_iter()
        .map(|item| crate::AccountMenuItem {
            section: (item.section)(),
            label: (item.label)(),
            icon: item.icon.clone(),
            open: item.open,
        })
        .collect()
}
