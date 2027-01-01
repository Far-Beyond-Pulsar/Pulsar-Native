//! Startup compatibility notices for known hardware/driver issues.

use std::process::Command;
use std::{path::PathBuf, sync::Arc};

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

use engine_state::known_issues::{matching_issues, HardwareProfile, KnownIssue};
use engine_state::{ConfigValue, GlobalSettings};
use gpui::{prelude::*, *};
use pulsar_settings::editor::compatibility as setting;
use ui::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dropdown::{Dropdown, DropdownState},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, IndexPath,
};
use ui_common::PulsarWindowExt as _;
use window_manager::{PulsarWindow, WindowConfig};

/// The matched issues the notice has to show: none when the run skips it, else
/// those whose id is not in `dismissed` (comma-separated). One that advises
/// another graphics API was asked about before the editor made its device.
fn issues_to_show(mut matched: Vec<KnownIssue>, dismissed: &str, skip: bool) -> Vec<KnownIssue> {
    if skip {
        matched.clear();
    } else {
        matched.retain(|issue| {
            issue.use_backend.is_none() && !dismissed.split(',').any(|id| id.trim() == issue.id)
        });
    }
    matched
}

fn dismissed_issues(settings: &GlobalSettings) -> String {
    match settings.get(setting::OWNER, setting::DISMISSED_ISSUES) {
        Some(ConfigValue::String(ids)) => ids,
        _ => String::new(),
    }
}

/// Adds the ids of `issues` to the saved list the notice no longer shows.
fn dismiss(settings: &GlobalSettings, issues: &[KnownIssue]) -> Result<(), String> {
    let saved = dismissed_issues(settings);
    let mut ids: Vec<&str> = saved
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect();
    for issue in issues {
        if !ids.contains(&issue.id.as_str()) {
            ids.push(&issue.id);
        }
    }
    settings
        .set_and_save(
            setting::OWNER,
            setting::DISMISSED_ISSUES,
            ConfigValue::String(ids.join(",")),
        )
        .map_err(|error| error.to_string())
}

/// Checks the compiled issue database and shows a notice screen before the
/// loading splash when the current machine and engine version are affected by
/// an issue the user has not dismissed. With `skip_notice` (scripted runs) the
/// matched issues are only logged.
pub fn open_before_loading(
    path: PathBuf,
    on_complete: Arc<dyn Fn(PathBuf, &mut gpui::App) + Send + Sync>,
    profile: HardwareProfile,
    engine_version: &'static str,
    skip_notice: bool,
    cx: &mut gpui::App,
) {
    let matched = matching_issues(&profile, engine_version);
    if skip_notice {
        for issue in &matched {
            tracing::warn!(
                "Compatibility notice skipped; known issue {}: {}",
                issue.id,
                issue.title
            );
        }
    }
    let issues = issues_to_show(
        matched,
        &dismissed_issues(&GlobalSettings::new()),
        skip_notice,
    );
    if issues.is_empty() {
        crate::open_checked(path, on_complete, skip_notice, cx).detach();
    } else {
        let backend_specific = issues
            .iter()
            .any(|issue| !issue.backend.trim().is_empty() && issue.backend.trim() != "*");
        let alternatives = if backend_specific {
            profile.backend_alternatives
        } else {
            Vec::new()
        };
        CompatibilityNotice::open((path, on_complete, issues, alternatives), cx);
    }
}

struct CompatibilityNotice {
    project_path: PathBuf,
    on_complete: Arc<dyn Fn(PathBuf, &mut gpui::App) + Send + Sync>,
    issues: Vec<KnownIssue>,
    backend_alternatives: Vec<(String, String)>,
    backend_dropdown: Entity<DropdownState<Vec<gpui::SharedString>>>,
    switch_error: Option<String>,
    dont_show_again: bool,
    /// Continue was pressed: the next window is on its way.
    continuing: bool,
}

impl CompatibilityNotice {
    fn continue_loading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.continuing = true;
        cx.notify();
        if self.dont_show_again {
            if let Err(error) = dismiss(&GlobalSettings::new(), &self.issues) {
                tracing::warn!("Could not save the dismissed compatibility notice: {error}");
            }
        }
        let path = self.project_path.clone();
        let opened = crate::open_checked(path, self.on_complete.clone(), false, cx);
        // This is the only window: closing it before the next one is open
        // quits the app.
        cx.spawn_in(window, async move |_, cx| {
            opened.await;
            cx.update(|window, _| window.remove_window()).ok();
        })
        .detach();
    }
}

#[window_manager::register_window]
impl PulsarWindow for CompatibilityNotice {
    type Params = (
        PathBuf,
        Arc<dyn Fn(PathBuf, &mut gpui::App) + Send + Sync>,
        Vec<KnownIssue>,
        Vec<(String, String)>,
    );

    fn window_name() -> &'static str {
        "CompatibilityNotice"
    }

    fn window_options(_: &Self::Params) -> WindowOptions {
        WindowConfig::dialog(620.0, 480.0)
    }

    fn build(params: Self::Params, window: &mut Window, cx: &mut gpui::App) -> Entity<Self> {
        let (project_path, on_complete, issues, backend_alternatives) = params;
        let backend_options = backend_alternatives
            .iter()
            .map(|(label, _)| gpui::SharedString::from(label.clone()))
            .collect();
        let initial_backend =
            (!backend_alternatives.is_empty()).then(|| IndexPath::default().row(0));
        let backend_dropdown =
            cx.new(|cx| DropdownState::new(backend_options, initial_backend, window, cx));
        cx.new(|_| Self {
            project_path,
            on_complete,
            issues,
            backend_alternatives,
            backend_dropdown,
            switch_error: None,
            dont_show_again: false,
            continuing: false,
        })
    }
}

impl Render for CompatibilityNotice {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let backend_alternatives = self.backend_alternatives.clone();
        let backend_dropdown = self.backend_dropdown.clone();
        let switch_entity = entity.clone();
        let switch_backend = Button::new("compatibility-switch-backend")
            .primary()
            .label("Switch and restart")
            .disabled(self.continuing)
            .on_click(move |_, _, cx| {
                let selected = backend_dropdown
                    .read(cx)
                    .selected_value()
                    .map(|value| value.to_string());
                let Some((_, preference)) = backend_alternatives
                    .iter()
                    .find(|(label, _)| selected.as_deref() == Some(label.as_str()))
                else {
                    return;
                };
                match switch_backend_and_restart(preference) {
                    Ok(()) => cx.quit(),
                    Err(error) => switch_entity.update(cx, |this, cx| {
                        this.switch_error = Some(error);
                        cx.notify();
                    }),
                }
            });
        let issue_cards = self.issues.iter().map(|issue| {
            v_flex()
                .w_full()
                .gap_2()
                .p_3()
                .rounded_md()
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(issue.title.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(issue.description.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("Issue {}", issue.id)),
                )
        });

        v_flex()
            .size_full()
            .gap_4()
            .p_5()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Known compatibility issue"))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child("Pulsar found a known issue for this graphics setup and engine version. Review the notice before continuing."))
            .child(v_flex().flex_1().w_full().gap_3().children(issue_cards))
            .children(self.switch_error.iter().map(|error| {
                div().text_sm().text_color(cx.theme().danger).child(error.clone())
            }))
            .child(
                Checkbox::new("compatibility-dont-show-again")
                    .label("Don't show this again")
                    .checked(self.dont_show_again)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.dont_show_again = *checked;
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .when(!self.backend_alternatives.is_empty(), |row| {
                        row.child(Dropdown::new(&self.backend_dropdown).placeholder("Select backend"))
                            .child(switch_backend)
                    })
                    .child(
                        Button::new("compatibility-continue")
                            .primary()
                            .label("Continue to loading screen")
                            .loading(self.continuing)
                            .disabled(self.continuing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.continue_loading(window, cx)),
                            ),
                    ),
            )
    }
}

fn switch_backend_and_restart(preference: &str) -> Result<(), String> {
    GlobalSettings::new()
        .set_and_save(
            "renderer",
            "backend_preference",
            ConfigValue::String(preference.to_owned()),
        )
        .map_err(|error| format!("Could not save the graphics backend setting: {error}"))?;

    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the Pulsar executable: {error}"))?;
    let mut command = Command::new(executable);
    command
        .args(std::env::args_os().skip(1))
        .current_dir(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
        .spawn()
        .map_err(|error| format!("Could not restart Pulsar: {error}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in gpui's `test` attribute.
    use super::{
        dismiss, dismissed_issues, issues_to_show, matching_issues, setting, CompatibilityNotice,
        ConfigValue, GlobalSettings, HardwareProfile, KnownIssue,
    };
    use gpui::{AppContext as _, TestAppContext};
    use std::sync::Arc;

    fn vulkan() -> HardwareProfile {
        HardwareProfile {
            backend: "Vulkan".into(),
            backend_alternatives: Vec::new(),
            manufacturer: "NVIDIA".into(),
            gpu_brand: "GeForce RTX 3060".into(),
            driver: "616.64".into(),
            os: "Windows 11".into(),
            arch: "x86_64".into(),
        }
    }

    fn issue(id: &str) -> KnownIssue {
        KnownIssue {
            id: id.into(),
            title: id.into(),
            ..KnownIssue::default()
        }
    }

    fn ids(issues: &[KnownIssue]) -> Vec<&str> {
        issues.iter().map(|issue| issue.id.as_str()).collect()
    }

    #[test]
    fn shows_matched_issues_that_were_not_dismissed() {
        let shown = issues_to_show(vec![issue("a"), issue("b")], "", false);
        assert_eq!(ids(&shown), ["a", "b"]);
        assert!(issues_to_show(vec![issue("a")], "a", false).is_empty());
    }

    #[test]
    fn a_new_issue_shows_after_others_were_dismissed() {
        let shown = issues_to_show(vec![issue("a"), issue("new"), issue("b")], "a, b", false);
        assert_eq!(ids(&shown), ["new"]);
    }

    #[test]
    fn a_dismissed_id_does_not_hide_one_it_is_part_of() {
        let shown = issues_to_show(vec![issue("vulkan")], "vulkan-writes", false);
        assert_eq!(ids(&shown), ["vulkan"]);
    }

    #[test]
    fn an_issue_that_was_asked_about_before_the_device_was_made_is_not_shown_again() {
        let asked = KnownIssue {
            use_backend: Some("dx12".into()),
            ..issue("asked")
        };
        let shown = issues_to_show(vec![asked, issue("a")], "", false);
        assert_eq!(ids(&shown), ["a"]);
    }

    #[test]
    fn a_skipped_run_shows_nothing() {
        assert!(issues_to_show(vec![issue("a")], "", true).is_empty());
    }

    #[test]
    fn the_compiled_vulkan_issue_can_be_dismissed() {
        let matched = matching_issues(&vulkan(), "0.1.0");
        assert!(!matched.is_empty());
        let dismissed = ids(&matched).join(",");
        assert!(issues_to_show(matched, &dismissed, false).is_empty());
    }

    #[test]
    fn dismissals_are_saved_and_load_again() {
        let config = engine_state::global_config();
        setting::register(config);
        let directory = tempfile::tempdir().expect("temporary directory");
        let settings = GlobalSettings::with_dir(directory.path());

        dismiss(&settings, &[issue("a")]).expect("save");
        dismiss(&settings, &[issue("a"), issue("b")]).expect("save");
        settings
            .set(
                setting::OWNER,
                setting::DISMISSED_ISSUES,
                ConfigValue::String(String::new()),
            )
            .expect("clear the value in memory");
        settings.load_all();

        assert_eq!(dismissed_issues(&settings), "a,b");
    }

    /// The notice is the only window at startup, and closing the last window
    /// quits: it stays until the one Continue leads to is open.
    #[gpui::test]
    fn continue_keeps_a_window_open_until_the_next_one(cx: &mut TestAppContext) {
        let project = tempfile::tempdir().expect("temporary directory");
        engine_fs::virtual_fs::write_file(
            &project.path().join("Pulsar.toml"),
            b"[project]\nname = \"p\"\n",
        )
        .expect("project file");
        // Nothing trusts a folder made just now, so that question comes next.
        pulsar_project::engine_record::record(project.path(), &"0.0.1".parse().unwrap())
            .expect("engine record");
        cx.update(|cx| {
            ui::init(cx);
            cx.set_global(window_manager::WindowManager::new());
        });
        let params = (
            project.path().to_path_buf(),
            Arc::new(|_, _: &mut gpui::App| {}) as _,
            vec![issue("a")],
            Vec::new(),
        );
        let (notice, cx) = cx.add_window_view(|window, cx| {
            let notice =
                <CompatibilityNotice as window_manager::PulsarWindow>::build(params, window, cx);
            Held(notice)
        });
        let notice = cx.read_entity(&notice, |held, _| held.0.clone());
        let first = cx.update(|window, _| window.window_handle());
        let open = |cx: &mut gpui::VisualTestContext| cx.cx.update(|cx| cx.windows());

        cx.update(|window, cx| notice.update(cx, |notice, cx| notice.continue_loading(window, cx)));
        assert_eq!(open(cx), [first], "the next window is not open yet");
        cx.run_until_parked();
        let after = open(cx);
        assert_eq!(after.len(), 1, "one window: {after:?}");
        assert_ne!(after[0], first, "the notice gave way to it");
    }

    struct Held(gpui::Entity<CompatibilityNotice>);

    impl gpui::Render for Held {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::Empty
        }
    }
}
