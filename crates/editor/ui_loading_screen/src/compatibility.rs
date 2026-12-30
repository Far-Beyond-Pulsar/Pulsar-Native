//! Startup compatibility notices for known hardware/driver issues.

use std::process::Command;
use std::{path::PathBuf, sync::Arc};

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

use engine_state::{ConfigValue, GlobalSettings};
use gpui::{prelude::*, *};
use pulsar_settings::editor::compatibility as setting;
use serde::Deserialize;
use ui::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dropdown::{Dropdown, DropdownState},
    h_flex, v_flex, ActiveTheme as _, IndexPath,
};
use ui_common::PulsarWindowExt as _;
use window_manager::{PulsarWindow, WindowConfig};

use crate::LoadingScreen;

const ISSUE_DATABASE: &str = include_str!("../data/known_issues.json");

/// Machine details used to match the compiled compatibility database.
#[derive(Clone, Debug)]
pub struct HardwareProfile {
    /// Graphics API selected for wgpu (for example `Vulkan` or `DX12`).
    pub backend: String,
    /// Other graphics backends with at least one enumerated adapter.
    pub backend_alternatives: Vec<(String, String)>,
    /// GPU vendor, e.g. `NVIDIA` or `AMD`.
    pub manufacturer: String,
    /// GPU model name reported by wgpu.
    pub gpu_brand: String,
    /// GPU driver version reported by wgpu or the platform.
    pub driver: String,
    /// OS name and version, joined for matching (for example `Windows 11`).
    pub os: String,
}

#[derive(Clone, Debug, Deserialize)]
struct IssueDatabase {
    #[serde(default)]
    issues: Vec<KnownIssue>,
}

#[derive(Clone, Debug, Deserialize)]
struct KnownIssue {
    id: String,
    title: String,
    description: String,
    #[serde(default)]
    manufacturer: String,
    #[serde(default)]
    driver: String,
    #[serde(default)]
    gpu_brand: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    backend: String,
    engine_version: VersionRange,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct VersionRange {
    /// Inclusive lower bound. Omit to match all earlier versions.
    min_inclusive: Option<String>,
    /// Exclusive upper bound. Omit to match all later versions.
    max_exclusive: Option<String>,
}

impl KnownIssue {
    fn matches(&self, profile: &HardwareProfile, engine_version: &str) -> bool {
        wildcard_matches(&self.manufacturer, &profile.manufacturer)
            && wildcard_matches(&self.driver, &profile.driver)
            && wildcard_matches(&self.gpu_brand, &profile.gpu_brand)
            && wildcard_matches(&self.os, &profile.os)
            && wildcard_matches(&self.backend, &profile.backend)
            && self.engine_version.matches(engine_version)
    }
}

impl VersionRange {
    fn matches(&self, version: &str) -> bool {
        let Some(version) = numeric_version(version) else {
            return false;
        };
        if self.min_inclusive.as_deref().is_some_and(|min| {
            numeric_version(min).is_none_or(|min| compare_versions(&version, &min).is_lt())
        }) {
            return false;
        }
        if self.max_exclusive.as_deref().is_some_and(|max| {
            numeric_version(max).is_none_or(|max| !compare_versions(&version, &max).is_lt())
        }) {
            return false;
        }
        true
    }
}

fn numeric_version(version: &str) -> Option<Vec<u64>> {
    let core = version
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()?;
    let mut parts = core.split('.').map(str::parse::<u64>);
    let mut numbers = Vec::new();
    for part in &mut parts {
        numbers.push(part.ok()?);
    }
    if numbers.is_empty() {
        None
    } else {
        Some(numbers)
    }
}

fn compare_versions(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    (0..len)
        .map(|index| {
            a.get(index)
                .copied()
                .unwrap_or(0)
                .cmp(&b.get(index).copied().unwrap_or(0))
        })
        .find(|ordering| !ordering.is_eq())
        .unwrap_or(std::cmp::Ordering::Equal)
}

fn wildcard_matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    let pattern = pattern.to_ascii_lowercase();
    let value = value.to_ascii_lowercase();
    let parts: Vec<_> = pattern.split('*').collect();
    let mut rest = value.as_str();
    let anchored_start = !pattern.starts_with('*');
    let anchored_end = !pattern.ends_with('*');

    for (index, part) in parts
        .iter()
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
    {
        let Some(position) = rest.find(part) else {
            return false;
        };
        if index == 0 && anchored_start && position != 0 {
            return false;
        }
        rest = &rest[position + part.len()..];
    }

    if anchored_end {
        parts.last().is_some_and(|last| value.ends_with(last))
    } else {
        true
    }
}

fn matching_issues(profile: &HardwareProfile, engine_version: &str) -> Vec<KnownIssue> {
    let database: IssueDatabase = match serde_json::from_str(ISSUE_DATABASE) {
        Ok(database) => database,
        Err(error) => {
            tracing::error!("Failed to parse compiled hardware issue database: {error}");
            return Vec::new();
        }
    };
    database
        .issues
        .into_iter()
        .filter(|issue| issue.matches(profile, engine_version))
        .collect()
}

/// The matched issues the notice has to show: none when the run skips it, else
/// those whose id is not in `dismissed` (comma-separated).
fn issues_to_show(mut matched: Vec<KnownIssue>, dismissed: &str, skip: bool) -> Vec<KnownIssue> {
    if skip {
        matched.clear();
    } else {
        matched.retain(|issue| !dismissed.split(',').any(|id| id.trim() == issue.id));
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
        LoadingScreen::open((path, on_complete), cx);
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
                            .on_click(move |_, window, cx| {
                                let (path, callback) = entity.update(cx, |this, _| {
                                    if this.dont_show_again {
                                        if let Err(error) =
                                            dismiss(&GlobalSettings::new(), &this.issues)
                                        {
                                            tracing::warn!(
                                                "Could not save the dismissed compatibility notice: {error}"
                                            );
                                        }
                                    }
                                    (this.project_path.clone(), this.on_complete.clone())
                                });
                                LoadingScreen::open((path, callback), cx);
                                window.remove_window();
                            }),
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
        dismiss, dismissed_issues, issues_to_show, matching_issues, setting, ConfigValue,
        GlobalSettings, HardwareProfile, KnownIssue, VersionRange,
    };

    fn vulkan() -> HardwareProfile {
        HardwareProfile {
            backend: "Vulkan".into(),
            backend_alternatives: Vec::new(),
            manufacturer: "NVIDIA".into(),
            gpu_brand: "GeForce RTX 3060".into(),
            driver: "616.64".into(),
            os: "Windows 11".into(),
        }
    }

    fn issue(id: &str) -> KnownIssue {
        KnownIssue {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            manufacturer: String::new(),
            driver: String::new(),
            gpu_brand: String::new(),
            os: String::new(),
            backend: String::new(),
            engine_version: VersionRange::default(),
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
}
