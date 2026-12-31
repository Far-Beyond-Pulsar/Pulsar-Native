//! Where this machine's editor draws the open project unlike a build of it.
//! The editor's device settings (`editor.renderer`) and the project's
//! (`project.renderer_device`) are two decisions, so they may differ; the one
//! that changes the picture is ray tracing, which meshes need to block and
//! bounce light.

use engine_state::known_issues::Advice;
use engine_state::settings::{BackendPreference, DevicePolicy};
use pulsar_findings::{Action, Category, Finding, SettingsWindow, Severity};

pub(super) const SOURCE: &str = "Renderer device";

pub(super) fn collect() -> Vec<Finding> {
    if engine_state::get_project_path().is_none() {
        return Vec::new();
    }
    let launch = engine_state::EngineContext::global()
        .and_then(|context| context.store.get::<engine_state::LaunchContext>());
    let (missing, against_advice) = launch.map_or((None, None), |launch| {
        let launch = launch.get();
        (launch.missing_backend, launch.against_advice)
    });
    let mut findings = findings(&DevicePolicy::editor(), &DevicePolicy::project());
    findings.extend(missing.map(missing_backend));
    findings.extend(against_advice.map(dangerous_backend));
    findings
}

fn dangerous_backend(advice: Advice) -> Finding {
    Finding::new(
        "backend-dangerous",
        Category::Project,
        Severity::Error,
        format!(
            "The editor runs on {}: save your work and switch to {}",
            advice.avoid.label(),
            advice.instead.label()
        ),
    )
    .detail(format!(
        "{} Set Graphics Backend to Automatic and restart the editor.",
        advice.issue.description
    ))
    .subject("Renderer device")
    .action(
        "Open Editor Settings",
        Action::OpenSettings {
            window: SettingsWindow::Editor,
            page: None,
        },
    )
}

fn missing_backend(backend: BackendPreference) -> Finding {
    let label = backend.label();
    Finding::new(
        "backend-missing",
        Category::Project,
        Severity::Warning,
        format!("The editor does not run on {label}, which this computer does not offer"),
    )
    .detail(format!(
        "Graphics Backend is set to {label} in Editor Settings, and no graphics card or driver \
         here offers it, so the editor started as if it were set to Automatic. Install the newest \
         graphics driver, or set Graphics Backend to Automatic."
    ))
    .subject("Renderer device")
    .action(
        "Open Editor Settings",
        Action::OpenSettings {
            window: SettingsWindow::Editor,
            page: None,
        },
    )
}

fn findings(editor: &DevicePolicy, project: &DevicePolicy) -> Vec<Finding> {
    let (title, detail, window) = match (editor.hardware_ray_queries, project.hardware_ray_queries)
    {
        (false, true) => (
            "The editor draws without ray tracing, a build of this project with it",
            "Hardware Ray Queries is off in Editor Settings and on in the project. Without it no \
             ray meets a mesh: light from the sky passes through walls, so interiors look brighter \
             and flatter here than in a build on a graphics card that traces rays. Turn on Editor \
             Settings > Renderer / Device > Hardware Ray Queries and restart the editor.",
            SettingsWindow::Editor,
        ),
        (true, false) => (
            "The editor draws with ray tracing, a build of this project without it",
            "Hardware Ray Queries is on in Editor Settings and off in the project. Without it no \
             ray meets a mesh: light from the sky passes through walls, so interiors look brighter \
             and flatter in a build than here. Turn on Hardware Ray Queries in the project's \
             Renderer Device settings, or turn it off in Editor Settings to see what a build draws.",
            SettingsWindow::Project,
        ),
        _ => return Vec::new(),
    };
    let label = match window {
        SettingsWindow::Editor => "Open Editor Settings",
        SettingsWindow::Project => "Open Project Settings",
    };
    vec![Finding::new(
        "ray-queries-differ",
        Category::Project,
        Severity::Warning,
        title,
    )
    .detail(detail)
    .subject("Renderer device")
    .action(label, Action::OpenSettings { window, page: None })]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backend_that_is_not_there_is_reported_with_the_setting_to_change() {
        let finding = missing_backend(BackendPreference::Dx12);
        assert!(finding.title.contains("Direct3D 12"));
        assert!(matches!(
            finding.actions[0].action,
            Action::OpenSettings {
                window: SettingsWindow::Editor,
                ..
            }
        ));
    }

    #[test]
    fn a_dangerous_backend_is_an_error_that_says_why_and_what_to_use() {
        let issue = engine_state::known_issues::KnownIssue {
            description: "Windows can crash.".into(),
            ..Default::default()
        };
        let finding = dangerous_backend(Advice {
            avoid: BackendPreference::Vulkan,
            instead: BackendPreference::Dx12,
            issue: Box::leak(Box::new(issue)),
        });
        assert_eq!(finding.severity, Severity::Error);
        assert!(finding.title.contains("Vulkan") && finding.title.contains("Direct3D 12"));
        assert!(finding.detail.contains("Windows can crash."));
    }

    #[test]
    fn a_device_that_traces_rays_on_one_side_only_is_reported_with_the_side_to_change() {
        let with = |hardware_ray_queries| DevicePolicy {
            hardware_ray_queries,
            ..DevicePolicy::project()
        };
        let window = |editor, project| match findings(&with(editor), &with(project)).as_slice() {
            [] => None,
            [finding] => match &finding.actions[0].action {
                Action::OpenSettings { window, .. } => Some(*window),
                _ => panic!("the finding opens a settings window"),
            },
            more => panic!("one finding at most, got {}", more.len()),
        };
        assert!(window(true, true).is_none());
        assert!(window(false, false).is_none());
        assert!(matches!(window(false, true), Some(SettingsWindow::Editor)));
        assert!(matches!(window(true, false), Some(SettingsWindow::Project)));
    }
}
