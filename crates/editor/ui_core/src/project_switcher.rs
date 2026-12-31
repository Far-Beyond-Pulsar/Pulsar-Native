//! Project Switcher - uses GenericPalette for searchable project selection

use directories::ProjectDirs;
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{App, Entity, EventEmitter};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use ui::IconName;
use ui_common::command_palette::{GenericPalette, PaletteDelegate, PaletteItem};
use ui_common::in_task::InTask as _;

/// Recent project metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentProject {
    pub name: String,
    pub path: String,
    pub last_opened: Option<String>,
    pub is_git: bool,
}

/// Recent projects list from disk
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RecentProjectsList {
    pub projects: Vec<RecentProject>,
}

impl PaletteItem for RecentProject {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.path
    }

    fn icon(&self) -> IconName {
        if self.is_git {
            IconName::GitBranch
        } else {
            IconName::Folder
        }
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["project", "open"]
    }
}

impl RecentProjectsList {
    pub fn load(path: &std::path::Path) -> Self {
        use ui_common::file_utils;
        file_utils::read_json(path).unwrap_or_default()
    }

    pub fn get_recent_projects_path() -> Option<PathBuf> {
        ProjectDirs::from("com", "Pulsar", "Pulsar_Engine")
            .map(|proj| proj.data_dir().join("recent_projects.json"))
    }
}

/// Event emitted when a project is selected
#[derive(Clone)]
pub struct ProjectSelected {
    pub project: RecentProject,
}

/// Delegate for the project switcher palette
#[derive(Default)]
pub struct ProjectSwitcherDelegate {
    projects: Vec<RecentProject>,
    pub selected_project: Option<RecentProject>,
}

impl ProjectSwitcherDelegate {
    /// Lists nothing until [`load_recent_projects`] has read the projects.
    pub fn new() -> Self {
        Self {
            projects: Vec::new(),
            selected_project: None,
        }
    }
}

impl PaletteDelegate for ProjectSwitcherDelegate {
    type Item = RecentProject;

    fn placeholder(&self) -> &str {
        "Search projects..."
    }

    fn categories(&self) -> Vec<(String, Vec<Self::Item>)> {
        // All projects in one "Recent Projects" category
        vec![("Recent Projects".to_string(), self.projects.clone())]
    }

    fn confirm(&mut self, item: &Self::Item) {
        self.selected_project = Some(item.clone());
    }

    fn categories_collapsed_by_default(&self) -> bool {
        false
    }
}

/// Type alias for the project switcher palette view
pub type ProjectSwitcherView = GenericPalette<ProjectSwitcherDelegate>;

impl EventEmitter<ProjectSelected> for ProjectSwitcherView {}

/// What choosing a project in the switcher does.
#[derive(Debug, PartialEq, Eq)]
pub enum Switch {
    /// It is the project this editor has open.
    Nothing,
    /// Nothing is open here yet: open it in this editor.
    Here,
    /// Another project is open: an editor holds one project for its whole
    /// life, so the other one gets a process of its own.
    NewProcess,
}

pub fn switch_to(open: Option<&Path>, chosen: &Path) -> Switch {
    match open {
        None => Switch::Here,
        Some(open) if open == chosen => Switch::Nothing,
        Some(_) => Switch::NewProcess,
    }
}

/// The command that starts `editor` on `project`.
pub fn editor_command(editor: &Path, project: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(editor);
    command.arg("--project-path").arg(project);
    command
}

/// Start another editor on `project`, leaving this one as it is.
pub fn open_in_new_process(project: &Path) -> std::io::Result<()> {
    editor_command(&std::env::current_exe()?, project)
        .spawn()
        .map(drop)
}

/// Read the recent projects at `path` in a task and list them in `view`.
pub fn load_recent_projects(
    view: &Entity<ProjectSwitcherView>,
    path: Option<PathBuf>,
    cx: &mut App,
) {
    view.update(cx, |_, cx| {
        cx.in_task(
            TaskDescription::new("Read recent projects", "projects", TaskDuration::Short),
            move |_| {
                path.map(|path| RecentProjectsList::load(&path))
                    .unwrap_or_default()
            },
            |palette, list, cx| {
                palette.delegate_mut().projects = list.projects;
                palette.delegate_changed(cx);
            },
        )
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;

    #[test]
    fn another_project_gets_an_editor_of_its_own() {
        let castle = Path::new("games/castle");
        assert_eq!(switch_to(None, castle), Switch::Here);
        assert_eq!(switch_to(Some(castle), castle), Switch::Nothing);
        assert_eq!(
            switch_to(Some(castle), Path::new("games/harbor")),
            Switch::NewProcess
        );
        let command = editor_command(Path::new("pulsar_engine"), castle);
        assert_eq!(command.get_program(), "pulsar_engine");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--project-path", "games/castle"]
        );
    }

    #[gpui::test]
    fn the_recent_projects_arrive_after_the_palette_opens(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        cx.update(ui::init);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("recent_projects.json");
        let list = RecentProjectsList {
            projects: vec![RecentProject {
                name: "Castle".into(),
                path: "games/castle".into(),
                last_opened: None,
                is_git: false,
            }],
        };
        std::fs::write(&path, serde_json::to_string(&list).unwrap()).unwrap();

        let window = cx.add_window(|_, _| gpui::Empty);
        let view = window
            .update(cx, |_, window, cx| {
                cx.new(|cx| GenericPalette::new(ProjectSwitcherDelegate::new(), window, cx))
            })
            .unwrap();
        cx.update(|cx| load_recent_projects(&view, Some(path), cx));
        assert!(
            view.read_with(cx, |view, _| view.delegate().projects.is_empty()),
            "not read on the UI thread"
        );
        for _ in 0..500 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| !view.delegate().projects.is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        view.read_with(cx, |view, _| {
            assert_eq!(view.delegate().projects[0].name, "Castle");
        });
    }
}
