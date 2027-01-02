//! Tools that describe the editor itself: its tasks and threads (the Tasks window),
//! its problems (the Problems panel) and its plugins, with the exact reason one did
//! not load (the Extensions window's data and the load report).

use std::time::UNIX_EPOCH;

use plugin_manager::LibraryOutcome;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{Value, json};

fn args(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn millis(time: std::time::SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

// ---- tasks and threads ---------------------------------------------------------------

fn tasks_list(arguments: &str) -> ToolResult {
    let arguments = args(arguments);
    let status = arguments
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("all")
        .to_ascii_lowercase();
    let category = arguments.get("category").and_then(Value::as_str);
    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(50, |n| n as usize)
        .clamp(1, 500);
    let mut tasks = editor_task_queue::global().snapshots();
    tasks.retain(|task| {
        let state = format!("{:?}", task.status).to_ascii_lowercase();
        let wanted = match status.as_str() {
            "all" => true,
            "active" => !task.status.is_finished(),
            other => state == other,
        };
        wanted
            && category.is_none_or(|c| task.category.eq_ignore_ascii_case(c))
            && title
                .as_ref()
                .is_none_or(|t| task.title.to_ascii_lowercase().contains(t))
    });
    // Newest first.
    tasks.sort_by_key(|task| std::cmp::Reverse(task.id.get()));
    let total = tasks.len();
    tasks.truncate(limit);
    let rows: Vec<Value> = tasks
        .iter()
        .map(|task| {
            json!({
                "id": task.id.get(),
                "title": task.title,
                "category": task.category,
                "status": format!("{:?}", task.status).to_lowercase(),
                "progress": task.progress,
                "detail": task.detail,
                "phase": task.phase,
                "error": task.error,
                "origin": task.origin,
                "worker": task.worker,
                "log_lines": task.log_lines,
                "idle_seconds": task.idle_for.as_secs_f64(),
                "stalled": task.stall.as_ref().map(|stall| stall.message.clone()),
                // What the task publishes about itself (a render runtime's size, state, window, frames).
                "details": task.details.iter().map(|(key, value)| json!([key, value])).collect::<Vec<_>>(),
                "submitted_ms": millis(task.submitted_at),
                "finished_ms": task.finished_at.map(millis),
            })
        })
        .collect();
    ToolResult::json(&json!({
        "tasks": rows,
        "matched": total,
        "note": "Read a task's log with logs_query (task_id) or logs_wait.",
    }))
}

fn tasks_timeline(arguments: &str) -> ToolResult {
    let arguments = args(arguments);
    let slower = arguments
        .get("waited_over_ms")
        .and_then(Value::as_u64)
        .map_or(0, u128::from);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(100, |n| n as usize)
        .clamp(1, 500);
    let snapshots = editor_task_queue::global().snapshots();
    let mut rows = editor_task_queue::timeline(&snapshots, std::time::SystemTime::now());
    rows.retain(|row| row.waited.as_millis() >= slower);
    let matched = rows.len();
    // The latest ones, still in the order they were submitted.
    rows.drain(..matched.saturating_sub(limit));
    let rows: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.id.get(),
                "submitted_by": row.parent.map(|id| id.get()),
                "title": row.title,
                "status": format!("{:?}", row.status).to_lowercase(),
                "submitted_at_ms": row.submitted.as_millis() as u64,
                "waited_ms": row.waited.as_millis() as u64,
                "ran_ms": row.ran.as_millis() as u64,
                "ran_meanwhile": row.ran_meanwhile.iter().map(|id| id.get()).collect::<Vec<_>>(),
            })
        })
        .collect();
    ToolResult::json(&json!({
        "tasks": rows,
        "matched": matched,
        "note": "Times count from the oldest task still on record. A wait is behind some of `ran_meanwhile`.",
    }))
}

fn threads_list(arguments: &str) -> ToolResult {
    let arguments = args(arguments);
    let owner = arguments.get("owner").and_then(Value::as_str);
    let threads: Vec<Value> = editor_task_queue::thread_snapshots()
        .iter()
        .filter(|thread| owner.is_none_or(|o| thread.owner.eq_ignore_ascii_case(o)))
        .map(|thread| {
            json!({
                "id": thread.id,
                "name": thread.name,
                "role": format!("{:?}", thread.role).to_lowercase(),
                "pool": thread.pool,
                "owner": thread.owner,
                "state": format!("{:?}", thread.state).to_lowercase(),
                "state_seconds": thread.state_for.as_secs_f64(),
                "alive_seconds": thread.alive_for.as_secs_f64(),
                "phase": thread.phase,
                "task_id": thread.task.map(|task| task.get()),
            })
        })
        .collect();
    ToolResult::json(&json!({ "threads": threads }))
}

fn tasks_cancel(arguments: &str) -> ToolResult {
    cancel_in(editor_task_queue::global(), arguments)
}

/// Cancel one task of `queue`, as the Tasks window's Cancel button does.
fn cancel_in(queue: &editor_task_queue::TaskQueue, arguments: &str) -> ToolResult {
    let Some(wanted) = args(arguments).get("id").and_then(Value::as_u64) else {
        return ToolResult::error(
            "`id` is required: a task's id from tasks_list. Nothing was changed.",
        );
    };
    let find = || {
        queue
            .snapshots()
            .into_iter()
            .find(|task| task.id.get() == wanted)
    };
    let Some(task) = find() else {
        return ToolResult::error(format!(
            "there is no task {wanted}; tasks_list shows the tasks there are. Nothing was changed."
        ));
    };
    // A finished task can still have children at work, so the queue decides.
    if !queue.cancel(task.id) {
        let status = find().map_or(task.status, |task| task.status);
        return ToolResult::error(format!(
            "task {wanted} (\"{}\") is {}; there is nothing to cancel. Nothing was changed.",
            task.title,
            format!("{status:?}").to_lowercase()
        ));
    }
    let status = find().map_or(task.status, |task| task.status);
    use editor_task_queue::TaskStatus::{Cancelled, Queued, Running};
    let note = match (task.status, status) {
        (_, Running) => {
            "Cancellation was requested. A running task stops only when its work checks for it, \
             so read tasks_list again."
        }
        (Queued, Cancelled) => "The task was still queued and never ran.",
        _ => "The task has ended; any of its children still at work were asked to stop.",
    };
    ToolResult::json(&json!({
        "id": wanted,
        "title": task.title,
        "status": format!("{status:?}").to_lowercase(),
        "note": note,
    }))
}

// ---- problems ------------------------------------------------------------------------

fn problems_list(arguments: &str) -> ToolResult {
    let arguments = args(arguments);
    let category = arguments
        .get("category")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let min = arguments
        .get("min_severity")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    // A dismissal just made may still be on its way to the file.
    editor_task_queue::writes::wait_for_saves();
    let dismissed = engine_state::get_project_path()
        .map(|project| ui_problems::utils::dismissed::load(project.as_ref()))
        .unwrap_or_default();
    let mut rows = Vec::new();
    for (source, set) in pulsar_findings::snapshot().iter() {
        for finding in set.iter() {
            if category
                .as_ref()
                .is_some_and(|c| finding.category.label().to_ascii_lowercase() != *c)
            {
                continue;
            }
            if let Some(min) = &min {
                let rank = |label: &str| match label {
                    "error" => 0,
                    "warning" | "warn" => 1,
                    _ => 2,
                };
                if rank(&finding.severity.label().to_ascii_lowercase()) > rank(min) {
                    continue;
                }
            }
            rows.push(json!({
                "source": source,
                "key": finding.key,
                // Code diagnostics are fixed, not dismissed.
                "dismissed": finding.category != pulsar_findings::Category::Code
                    && ui_problems::utils::dismissed::holds(&dismissed, source, &finding.key),
                "category": finding.category.label(),
                "severity": finding.severity.label(),
                "title": finding.title,
                "detail": finding.detail,
                "subject": finding.subject,
                "metric": finding.metric,
                "location": format!("{:?}", finding.location),
                "actions": finding.actions.iter().map(|a| a.label.clone()).collect::<Vec<_>>(),
            }));
        }
    }
    ToolResult::json(&json!({
        "findings": rows,
        "note": "The Problems panel's findings (project, performance, editor). Code diagnostics (compiler and language-server errors) are per file and not listed here.",
    }))
}

// ---- plugins -------------------------------------------------------------------------

fn plugins_list(arguments: &str) -> ToolResult {
    let arguments = args(arguments);
    let only_problems = arguments
        .get("only_problems")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let contributions = arguments
        .get("contributions")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let layout = pulsar_install_layout::InstallLayout::of_running_engine();
    let report = plugin_manager::load_report();
    let Some(manager) = plugin_manager::global() else {
        return ToolResult::error("the plugin manager is not running yet");
    };
    let catalog = manager.read().catalog();

    let libraries: Vec<Value> = report
        .libraries
        .iter()
        .map(|library| {
            let (status, reason, plugin_id, stage) = match &library.outcome {
                LibraryOutcome::Prepared => ("prepared", None, None, None),
                LibraryOutcome::Loaded { plugin_id } => {
                    ("loaded", None, Some(plugin_id.clone()), None)
                }
                LibraryOutcome::Linked { plugin_id } => {
                    ("linked_skipped", None, Some(plugin_id.clone()), None)
                }
                LibraryOutcome::Failed { stage, reason } => {
                    ("failed", Some(reason.clone()), None, Some(*stage))
                }
            };
            json!({
                "file": library.file,
                "path": library.path.display().to_string(),
                "status": status,
                "plugin_id": plugin_id,
                "failed_at": stage,
                "reason": reason,
                "renamed_imports": library.renamed_imports,
            })
        })
        .collect();
    let failed = report
        .libraries
        .iter()
        .filter(|l| matches!(l.outcome, LibraryOutcome::Failed { .. }))
        .count();
    let skipped_linked = report
        .libraries
        .iter()
        .filter(|l| matches!(l.outcome, LibraryOutcome::Linked { .. }))
        .count();
    let renamed = report
        .libraries
        .iter()
        .filter(|l| !l.renamed_imports.is_empty())
        .count();

    let mut plugins: Vec<Value> = catalog
        .plugins
        .iter()
        .map(|plugin| {
            let library = catalog
                .libraries
                .iter()
                .find(|details| details.metadata.id.as_str() == plugin.descriptor.id);
            let mut by_category = serde_json::Map::new();
            for summary in &plugin.contributions {
                let entry = by_category
                    .entry(summary.category.to_owned())
                    .or_insert_with(|| json!({ "count": 0, "ids": [] }));
                entry["count"] = json!(entry["count"].as_u64().unwrap_or(0) + 1);
                if contributions
                    && let Some(ids) = entry["ids"].as_array_mut() {
                        ids.push(json!(summary.id));
                    }
            }
            let linked = plugin_manager::is_linked(&plugin.descriptor.id);
            json!({
                "id": plugin.descriptor.id,
                "name": plugin.descriptor.name,
                "root_crate": plugin.descriptor.root,
                "version": library.map(|l| l.metadata.version.to_string()),
                "library_path": library.map(|l| l.library_path.display().to_string()),
                "library_loaded": library.is_some(),
                // Linked into the executable (`link-plugins`): registered by the editor itself, no library.
                "linked": linked,
                "enabled_in_project": plugin.enabled,
                "editor_only": plugin.descriptor.editor_only,
                "requires": plugin.requirements.iter().map(|r| format!("{r:?}")).collect::<Vec<_>>(),
                "contributes": by_category,
                "editors": library.map(|l| l.editors.clone()),
                "components": library.map(|l| l.components.clone()),
                "ai_tools": library.map(|l| l.ai_tools.clone()),
            })
        })
        .collect();
    if only_problems {
        plugins.retain(|p| {
            !(p["library_loaded"].as_bool().unwrap_or(false)
                || p["linked"].as_bool().unwrap_or(false))
                || !p["enabled_in_project"].as_bool().unwrap_or(true)
        });
    }
    let activation: Vec<String> = catalog
        .activation
        .as_ref()
        .map(|resolution| format!("{resolution:?}"))
        .into_iter()
        .collect();
    let problems: Vec<String> = catalog.problems.iter().map(|p| format!("{p:?}")).collect();

    ToolResult::json(&json!({
        "plugin_directory": layout.plugins_dir().display().to_string(),
        "directory_used_for_load": report.directory.as_ref().map(|d| d.display().to_string()),
        "directory_exists": report.directory_exists,
        "libraries_found": report.libraries.len(),
        "libraries_loaded": report.libraries.len() - failed - skipped_linked,
        // Plugins linked into the executable (`--features link-plugins`; render_bps otherwise) and the
        // libraries of them the loader left alone.
        "plugins_linked": plugin_manager::linked_plugins().iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
        "libraries_skipped_because_linked": skipped_linked,
        "libraries_failed": failed,
        "libraries_with_renamed_imports": renamed,
        "libraries": libraries,
        "plugins": plugins,
        "engine_contributions": catalog.engine.len(),
        "catalog_problems": problems,
        "activation": activation,
        "note": "`libraries` is what loading each library file did, with the exact reason for a failure (the OS loader's error with the imports the library is missing, an integrity or version refusal, a dependency or constructor failure) and the imports renamed for a shared library of another build (the plugin_compat copies). `plugins` is every installed plugin with whether its library loaded (or `linked` into the executable) and whether the project enables it.",
    }))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "tasks_list",
        title: "List editor tasks",
        description: "The editor tasks the Tasks window lists: every background job (builds, imports, loads, services) with id, title, category, status (queued/running/succeeded/failed/cancelled), progress, phase, error, origin (file:line that created it), log line count and a stall report if it is stuck. Newest first. Read one task's log with logs_query (task_id).",
        input_schema: r#"{"type":"object","properties":{"status":{"type":"string","enum":["all","active","queued","running","succeeded","failed","cancelled"],"description":"Which tasks (default all; active = not finished)."},"category":{"type":"string","description":"Only this category (Build, Game, fs, mcp, ui, ...)."},"title":{"type":"string","description":"Only tasks whose title contains this text."},"limit":{"type":"integer","description":"At most this many (default 50, at most 500)."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: tasks_list,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "tasks_timeline",
        title: "Replay task waits",
        description: "The editor tasks in the order they were submitted, with the task that submitted each, how long it waited to start, how long it ran and which tasks ran while it waited. For finding why work was slow to start.",
        input_schema: r#"{"type":"object","properties":{"waited_over_ms":{"type":"integer","description":"Only tasks that waited at least this long (default 0)."},"limit":{"type":"integer","description":"At most this many, the latest (default 100, at most 500)."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: tasks_timeline,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "tasks_cancel",
        title: "Cancel an editor task",
        description: "Cancel one editor task and the tasks it started as children, as the Cancel button of the Tasks window does. A queued task never runs. A running task is asked to stop and does so only when its work checks for it; what it already wrote stays. Refused when there is nothing left to cancel.",
        input_schema: r#"{"type":"object","properties":{"id":{"type":"integer","description":"The task's id, from tasks_list."}},"required":["id"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: tasks_cancel,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "threads_list",
        title: "List editor threads",
        description: "The threads the editor registered (the Tasks window's Threads view): name, role (main, render, service, editor worker, tokio, rayon, io), pool, owner, state and how long, the phase it last reported and the task it is polling.",
        input_schema: r#"{"type":"object","properties":{"owner":{"type":"string","description":"Only threads of this owner (a crate or subsystem name)."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: threads_list,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "problems_list",
        title: "List problems",
        description: "The Problems panel's findings: failed builds and game crashes, plugin resolution problems, performance findings (streaming, frame budget, renderer warnings) and editor findings (stalled tasks, UI freezes). Each has a source, category, severity, title, detail (what to do) and subject. `dismissed` is true for one the project dismissed (problems_dismiss): the panel hides it.",
        input_schema: r#"{"type":"object","properties":{"category":{"type":"string","enum":["code","performance","project","editor"],"description":"Only this tab."},"min_severity":{"type":"string","enum":["error","warning","info"],"description":"This severity and worse."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: problems_list,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "plugins_list",
        title: "List plugins and why one did not load",
        description: "Every installed plugin (id, name, version, library path, whether its library loaded, whether the open project enables it, what it contributes by category) and what loading each library file did: the plugin directory in use and whether it exists, per library loaded or failed with the exact reason (the OS loader's error with the imports the library is missing, an integrity or version refusal, a dependency or constructor failure) and which libraries needed imports renamed for a shared library of another build (the plugin_compat copies). Use only_problems to see just what is missing.",
        input_schema: r#"{"type":"object","properties":{"only_problems":{"type":"boolean","description":"List only plugins whose library did not load or that the project disables."},"contributions":{"type":"boolean","description":"Also list every contributed id per category (long)."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: plugins_list,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_task_queue::{TaskDescription, TaskDuration, TaskQueue};

    fn text(result: &ToolResult) -> String {
        format!("{result:?}")
    }

    #[test]
    fn cancelling_needs_the_id_of_a_task_there_is() {
        let queue = TaskQueue::new();
        let missing = cancel_in(&queue, "{}");
        assert!(missing.is_error, "{}", text(&missing));
        assert!(text(&missing).contains("`id` is required"));
        let unknown = cancel_in(&queue, r#"{"id":999999}"#);
        assert!(unknown.is_error, "{}", text(&unknown));
        assert!(text(&unknown).contains("no task 999999"));
    }

    #[test]
    fn a_running_task_is_asked_to_stop_and_an_ended_one_is_refused() {
        let queue = TaskQueue::new();
        let task = queue.persistent_task(
            TaskDescription::new("Bake", "test", TaskDuration::Long),
            None,
        );
        let id = queue.snapshots()[0].id.get();
        let arguments = format!(r#"{{"id":{id}}}"#);

        let asked = cancel_in(&queue, &arguments);
        assert!(!asked.is_error, "{}", text(&asked));
        assert!(task.context().is_cancelled());

        task.finish();
        let refused = cancel_in(&queue, &arguments);
        assert!(refused.is_error, "{}", text(&refused));
        assert!(text(&refused).contains("nothing to cancel"));
    }
}
