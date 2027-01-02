//! The `problems_dismiss` MCP tool. It goes through the drawer, as the
//! Dismiss button does, so an open panel shows the change and does not write
//! its old list over it.

use std::time::Duration;

use gpui::{App, Global, WeakEntity};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};

use crate::ProblemsDrawer;

const PATIENCE: Duration = Duration::from_secs(10);

/// The drawer of the open project.
pub(crate) struct ToolDrawer(pub(crate) WeakEntity<ProblemsDrawer>);

impl Global for ToolDrawer {}

#[derive(Debug)]
struct Wanted {
    /// `<source>|<key>`, as the drawer and the project's file name a finding.
    id: String,
    restore: bool,
}

fn wanted(arguments: &str) -> Result<Wanted, String> {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or_default();
    let text = |name: &str| {
        arguments[name]
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                format!("`{name}` is required, as problems_list gives it. Nothing was changed.")
            })
    };
    // The part after `#` names one instance; a dismissal is for all of them.
    let source = text("source")?;
    let source = source.split('#').next().unwrap_or(source);
    // A wrong type must not fall back to dismissing.
    let restore = match &arguments["restore"] {
        Value::Null => false,
        Value::Bool(restore) => *restore,
        _ => return Err("`restore` is true or false. Nothing was changed.".into()),
    };
    Ok(Wanted {
        id: format!("{source}|{}", text("key")?),
        restore,
    })
}

fn dismiss(wanted: &Wanted, cx: &mut App) -> Result<Value, String> {
    let drawer = cx
        .try_global::<ToolDrawer>()
        .and_then(|panel| panel.0.upgrade())
        .ok_or("the Problems panel has no project yet")?;
    let changed = drawer.update(cx, |drawer, cx| {
        drawer.set_dismissed(&wanted.id, !wanted.restore, cx)
    })?;
    Ok(json!({
        "id": wanted.id,
        "dismissed": !wanted.restore,
        "changed": changed,
    }))
}

fn problems_dismiss(arguments: &str) -> ToolResult {
    let outcome = wanted(arguments)
        .and_then(|wanted| ui_common::ui_call::call(PATIENCE, move |cx| dismiss(&wanted, cx))?);
    match outcome {
        Ok(answer) => ToolResult::json(&answer),
        Err(error) => ToolResult::error(error),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "problems_dismiss",
        title: "Dismiss a problem",
        description: "Dismiss a finding of the Problems panel for this project, or restore a dismissed one, as its Dismiss and Restore buttons do. The dismissal is saved in .pulsar/dismissed_findings.txt. It hides the finding in the panel and fixes nothing: problems_list still lists it, marked `dismissed`.",
        input_schema: r#"{"type":"object","properties":{"source":{"type":"string","description":"The finding's source, from problems_list."},"key":{"type":"string","description":"The finding's key, from problems_list."},"restore":{"type":"boolean","description":"Bring a dismissed finding back instead (default false)."}},"required":["source","key"]}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: problems_dismiss,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use pulsar_findings::{Category, Finding, Severity};

    struct Host;

    impl gpui::Render for Host {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    #[test]
    fn a_finding_is_named_by_its_source_without_the_instance_and_its_key() {
        let named = wanted(r#"{"source":"Renderer#2","key":"pool"}"#).unwrap();
        assert_eq!(named.id, "Renderer|pool");
        assert!(!named.restore);
        for refused in [
            r#"{"key":"pool"}"#,
            r#"{"source":"Renderer"}"#,
            r#"{"source":"Renderer","key":"pool","restore":"true"}"#,
        ] {
            let error = wanted(refused).unwrap_err();
            assert!(error.contains("Nothing was changed"), "{error}");
        }
    }

    #[gpui::test]
    fn dismissing_is_saved_with_the_project_and_can_be_restored(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        pulsar_findings::publish(
            "DismissTool#1",
            vec![Finding::new(
                "pool",
                Category::Performance,
                Severity::Warning,
                "Pool is full",
            )],
        );
        let (_host, cx) = cx.add_window_view(|_, _| Host);
        let drawer = cx.update(|window, app| {
            ui::init(app);
            app.new(|cx| ProblemsDrawer::new(window, cx))
        });
        let saved = || {
            editor_task_queue::writes::wait_for_saves();
            crate::utils::dismissed::load(project.path())
        };

        drawer.update(cx, |drawer, cx| {
            let refused = drawer.set_dismissed("DismissTool|pool", true, cx);
            assert_eq!(refused, Err("no project is open".to_string()));
            // Set directly: `set_project_root` would read the file in a task.
            drawer.project_root = Some(project.path().to_path_buf());

            let unknown = drawer.set_dismissed("DismissTool|other", true, cx);
            assert!(unknown.unwrap_err().contains("no finding"));
            assert_eq!(drawer.set_dismissed("DismissTool|pool", true, cx), Ok(true));
            assert_eq!(
                drawer.set_dismissed("DismissTool|pool", true, cx),
                Ok(false)
            );
        });
        assert!(saved().contains("DismissTool|pool"));

        drawer.update(cx, |drawer, cx| {
            assert_eq!(
                drawer.set_dismissed("DismissTool|pool", false, cx),
                Ok(true)
            );
        });
        assert!(!saved().contains("DismissTool|pool"));
        pulsar_findings::publish("DismissTool#1", Vec::new());
    }
}
