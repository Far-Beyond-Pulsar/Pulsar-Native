//! The MCP tools `keybindings_list` and `keybindings_set`: what the Keyboard
//! Shortcuts window shows and does.
//!
//! A change goes through [`store::edit`], as the window's do. What a change
//! needs is decided first, by [`plan`], so that a refused call writes nothing.

use std::path::PathBuf;
use std::time::Duration;

use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{Value, json};

use crate::handlers::MAX_STROKES;
use crate::utils::overrides::{self, Binding, Clash, ClashKind, Entry, Override};
use crate::utils::registry::{self, ActionInfo};
use crate::utils::store::{self, KeybindingStore};
use crate::utils::view_model::{self, ActionEntry, Filter};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
const UI_WAIT: Duration = Duration::from_secs(10);

/// What the editor knows of shortcuts now.
struct Shortcuts {
    actions: Vec<ActionInfo>,
    defaults: Vec<Entry>,
    user: Vec<Override>,
    warnings: Vec<String>,
    read_only: Option<String>,
}

fn project() -> Option<PathBuf> {
    engine_state::get_project_path().map(PathBuf::from)
}

fn read(cx: &mut gpui::App) -> Shortcuts {
    let store = KeybindingStore::for_project(project().as_deref(), cx);
    let user = store.overrides.clone();
    let warnings = store.warnings.clone();
    let read_only = store.read_only.clone();
    Shortcuts {
        actions: registry::actions(cx),
        defaults: registry::defaults(cx),
        user,
        warnings,
        read_only,
    }
}

fn described(entry: &ActionEntry) -> Value {
    let bindings: Vec<Value> = entry
        .bindings
        .iter()
        .map(|view| {
            let mut out = json!({ "keystrokes": view.binding.keystrokes, "user": view.user });
            if let Some(context) = &view.binding.context {
                out["context"] = json!(context);
            }
            if let Some(params) = &view.binding.params {
                out["params"] = params.clone();
            }
            if let Some(other) = &view.shadowed_by {
                out["shadowed_by"] = json!(other);
            }
            out
        })
        .collect();
    let mut out = json!({
        "action": entry.info.name,
        "title": entry.info.title,
        "group": entry.info.namespace,
        "bindable": entry.info.bindable,
        "changed": entry.customized,
        "bindings": bindings,
    });
    if let Some(doc) = &entry.info.doc {
        out["description"] = json!(doc);
    }
    out
}

fn listed(shortcuts: &Shortcuts, arguments: &Value) -> Result<Value, String> {
    let query = arguments
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let filter = match arguments.get("filter").and_then(Value::as_str) {
        None | Some("all") => Filter::All,
        Some("changed") => Filter::Customized,
        Some("unbound") => Filter::Unbound,
        Some("conflicts") => Filter::Conflicts,
        Some(other) => {
            return Err(format!(
                "`filter` is all, changed, unbound or conflicts, not {other}"
            ));
        }
    };
    let count = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_u64)
            .map(|n| n as usize)
    };
    let offset = count("offset").unwrap_or(0);
    let limit = count("limit").unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let entries =
        view_model::build_entries(&shortcuts.actions, &shortcuts.defaults, &shortcuts.user);
    let found: Vec<&ActionEntry> = entries
        .iter()
        .filter(|entry| view_model::matches(entry, query, filter))
        .collect();
    let total = found.len();
    let page: Vec<Value> = found
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(described)
        .collect();
    let mut answer = json!({ "total": total, "offset": offset, "actions": page });
    let next = offset.saturating_add(limit);
    if next < total {
        answer["next_offset"] = json!(next);
    }
    if !shortcuts.warnings.is_empty() {
        answer["warnings"] = json!(shortcuts.warnings);
    }
    if let Some(reason) = &shortcuts.read_only {
        answer["read_only"] = json!(reason);
    }
    Ok(answer)
}

/// One call of `keybindings_set`, checked for form.
#[derive(Debug)]
struct Request {
    operation: Operation,
    action: String,
    keystrokes: Option<String>,
    context: Option<String>,
    instead_of: Option<String>,
    take_over: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Operation {
    Bind,
    Unbind,
    Reset,
}

fn keys(text: &str) -> Result<String, String> {
    let keys = registry::normalize_keystrokes(text)
        .map_err(|error| format!("`{text}` are no keystrokes: {error}"))?;
    if keys.split_whitespace().count() > MAX_STROKES {
        return Err(format!("a shortcut can have at most {MAX_STROKES} keys"));
    }
    Ok(keys)
}

fn request(arguments: &Value) -> Result<Request, String> {
    let text = |name: &str| arguments.get(name).and_then(Value::as_str);
    let operation = match text("operation") {
        Some("bind") => Operation::Bind,
        Some("unbind") => Operation::Unbind,
        Some("reset") => Operation::Reset,
        _ => return Err("`operation` is needed: bind, unbind or reset".to_owned()),
    };
    let action = text("action")
        .ok_or("`action` is needed, as keybindings_list names it")?
        .to_owned();
    let keystrokes = text("keystrokes").map(keys).transpose()?;
    if keystrokes.is_none() && operation != Operation::Reset {
        return Err("`keystrokes` is needed".to_owned());
    }
    let context = match text("context") {
        Some(context) => registry::normalize_context(context)
            .map_err(|error| format!("the context is not valid: {error}"))?,
        None => None,
    };
    Ok(Request {
        operation,
        action,
        keystrokes,
        context,
        instead_of: text("instead_of").map(keys).transpose()?,
        take_over: arguments.get("take_over").and_then(Value::as_bool) == Some(true),
    })
}

/// The edit a request needs.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    remove: Option<Binding>,
    add: Option<Binding>,
    reset: Option<String>,
    /// Chords that the new keys start, or that start them: the window shows
    /// them too, and they are left as they are.
    chords: Vec<Clash>,
}

impl Plan {
    fn changes_nothing(&self) -> bool {
        self.remove.is_none() && self.add.is_none() && self.reset.is_none()
    }

    fn apply(&self, defaults: &[Entry], user: &mut Vec<Override>) {
        if let Some(action) = &self.reset {
            overrides::reset_action(defaults, user, action);
        }
        if let Some(old) = &self.remove {
            overrides::remove_binding(defaults, user, old);
        }
        if let Some(new) = &self.add {
            overrides::add_binding(defaults, user, new.clone(), true);
        }
    }
}

/// What `request` changes, or why it is refused.
fn plan(
    actions: &[ActionInfo],
    defaults: &[Entry],
    user: &[Override],
    request: &Request,
) -> Result<Plan, String> {
    let info = actions
        .iter()
        .find(|info| info.name == request.action)
        .ok_or_else(|| {
            format!(
                "there is no action {}; keybindings_list names them",
                request.action
            )
        })?;
    let mut plan = Plan::default();
    if request.operation == Operation::Reset {
        if overrides::is_customized(defaults, user, &info.name) {
            plan.reset = Some(info.name.clone());
        }
        return Ok(plan);
    }

    let live = overrides::effective_with(defaults, user);
    let bound = |keys: &str| {
        live.iter()
            .find(|b| b.action == info.name && b.keystrokes == keys && b.context == request.context)
    };
    let not_bound = |keys: &str| {
        let has: Vec<String> = live
            .iter()
            .filter(|b| b.action == info.name)
            .map(|b| match &b.context {
                Some(context) => format!("{} in {context}", b.keystrokes),
                None => b.keystrokes.clone(),
            })
            .collect();
        format!(
            "{} is not bound to {keys} in that context (it has: {})",
            info.name,
            if has.is_empty() {
                "nothing".to_owned()
            } else {
                has.join(", ")
            }
        )
    };
    let keystrokes = request.keystrokes.as_deref().unwrap_or_default();

    if request.operation == Operation::Unbind {
        let binding = bound(keystrokes).ok_or_else(|| not_bound(keystrokes))?;
        plan.remove = Some(binding.clone());
        return Ok(plan);
    }

    if !info.bindable {
        return Err(format!(
            "{} needs parameters, so it cannot be bound here, as in the window; a person can add \
             it to the file by hand",
            info.name
        ));
    }
    if let Some(old) = &request.instead_of {
        let binding = bound(old).ok_or_else(|| not_bound(old))?;
        if old != keystrokes {
            plan.remove = Some(binding.clone());
        }
    }
    let clashes = overrides::find_clashes(&live, keystrokes, &request.context, Some(&info.name));
    let (same, chords): (Vec<Clash>, Vec<Clash>) =
        clashes.into_iter().partition(|c| c.kind == ClashKind::Same);
    if !same.is_empty() && !request.take_over {
        let holders: Vec<&str> = same.iter().map(|c| c.binding.action.as_str()).collect();
        return Err(format!(
            "{keystrokes} is bound to {} in that context. Pass `take_over: true` to take the keys \
             from it",
            holders.join(", ")
        ));
    }
    if bound(keystrokes).is_none() || !same.is_empty() {
        plan.add = Some(Binding {
            action: info.name.clone(),
            keystrokes: keystrokes.to_owned(),
            context: request.context.clone(),
            params: None,
        });
        plan.chords = chords;
    }
    Ok(plan)
}

/// Plan and make one change, on the UI thread.
fn change(request: &Request, cx: &mut gpui::App) -> Result<Value, String> {
    let now = read(cx);
    let planned = plan(&now.actions, &now.defaults, &now.user, request)?;
    if !planned.changes_nothing() {
        if project().is_none() {
            return Err("open a project to keep keybindings".to_owned());
        }
        store::edit(project().as_deref(), cx, |defaults, user| {
            planned.apply(defaults, user)
        })?;
        crate::screen::refresh_open_window(cx);
    }
    let after = read(cx);
    let entries = view_model::build_entries(&after.actions, &after.defaults, &after.user);
    let mut answer = entries
        .iter()
        .find(|entry| entry.info.name == request.action)
        .map(described)
        .unwrap_or_else(|| json!({ "action": request.action }));
    answer["written"] = json!(!planned.changes_nothing());
    if !planned.chords.is_empty() {
        let chords: Vec<Value> = planned
            .chords
            .iter()
            .map(|c| json!({ "action": c.binding.action, "keystrokes": c.binding.keystrokes }))
            .collect();
        answer["chord_clashes"] = json!(chords);
    }
    if !after.warnings.is_empty() {
        answer["warnings"] = json!(after.warnings);
    }
    Ok(answer)
}

fn arguments_of(arguments: &str) -> Result<Value, String> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(arguments).map_err(|error| format!("the arguments are not JSON: {error}"))
}

fn result(tool: &str, result: Result<Value, String>) -> ToolResult {
    match result {
        Ok(value) => ToolResult::json(&value),
        Err(message) => ToolResult::error(format!("{tool}: {message}")),
    }
}

fn keybindings_list(arguments: &str) -> ToolResult {
    let run = || {
        let arguments = arguments_of(arguments)?;
        let shortcuts = ui_common::ui_call::call(UI_WAIT, read)?;
        listed(&shortcuts, &arguments)
    };
    result("keybindings_list", run())
}

fn keybindings_set(arguments: &str) -> ToolResult {
    let run = || {
        let request = request(&arguments_of(arguments)?)
            .map_err(|error| format!("{error}; nothing was changed"))?;
        ui_common::ui_call::call(UI_WAIT, move |cx| change(&request, cx))?
    };
    result("keybindings_set", run())
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "keybindings_list",
        title: "List keyboard shortcuts",
        description: "List the editor's actions with the shortcuts bound to each now, as the Keyboard Shortcuts window does. `user` marks a binding of the open project's file, `changed` an action the project changed, and `shadowed_by` the action that takes the keys, so that the binding never fires. Answers `total` and, when there is more, `next_offset`.",
        input_schema: r#"{"type":"object","additionalProperties":false,"properties":{"query":{"type":"string","description":"Words to find in the action's names, description or keys. A word with a modifier, such as ctrl+k, finds only bindings with that keystroke."},"filter":{"type":"string","enum":["all","changed","unbound","conflicts"],"description":"As the window's filters; all if not given."},"offset":{"type":"integer","minimum":0,"description":"How many to skip."},"limit":{"type":"integer","minimum":1,"maximum":500,"description":"How many to answer, 50 if not given."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: keybindings_list,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "keybindings_set",
        title: "Change a keyboard shortcut",
        description: "Change one shortcut of the open project, as the Keyboard Shortcuts window does: it is saved in .pulsar/keybindings.json and takes effect at once. `bind` adds keystrokes to an action (with `instead_of`, in place of keys it has); keys another action holds in the same context are refused unless `take_over` is true. `unbind` removes one binding. `reset` puts an action's default shortcuts back and drops what the person changed of it; keys that another action was given stay with that one. There is no undo step. `written` says whether the file changed.",
        input_schema: r#"{"type":"object","additionalProperties":false,"required":["operation","action"],"properties":{"operation":{"type":"string","enum":["bind","unbind","reset"],"description":"What to do."},"action":{"type":"string","description":"The action, as keybindings_list names it."},"keystrokes":{"type":"string","description":"For bind and unbind: such as ctrl-j, or ctrl-k ctrl-s for a chord."},"context":{"type":"string","description":"Where the binding applies, as keybindings_list answers it; everywhere if not given."},"instead_of":{"type":"string","description":"For bind: keystrokes of this action, in the same context, that the new ones replace."},"take_over":{"type":"boolean","description":"For bind: take the keys from the action that holds them."}}}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: keybindings_set,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, bindable: bool) -> ActionInfo {
        let (namespace, title) = registry::describe_name(name);
        ActionInfo {
            name: name.to_owned(),
            namespace,
            title,
            doc: None,
            bindable,
        }
    }

    fn shortcuts() -> Shortcuts {
        Shortcuts {
            actions: vec![
                info("app::Toggle", true),
                info("app::Back", true),
                info("app::Create", false),
            ],
            defaults: vec![
                Entry::Bind(Binding::new("app::Toggle", "ctrl-space", None)),
                Entry::Bind(Binding::new("app::Back", "alt-left", None)),
            ],
            user: Vec::new(),
            warnings: Vec::new(),
            read_only: None,
        }
    }

    fn planned(user: &[Override], arguments: Value) -> Result<Plan, String> {
        let now = shortcuts();
        plan(&now.actions, &now.defaults, user, &request(&arguments)?)
    }

    fn live(user: &[Override], action: &str) -> Vec<String> {
        overrides::effective_with(&shortcuts().defaults, user)
            .into_iter()
            .filter(|b| b.action == action)
            .map(|b| b.keystrokes)
            .collect()
    }

    #[test]
    fn keys_another_action_holds_need_take_over() {
        let arguments =
            json!({"operation": "bind", "action": "app::Toggle", "keystrokes": "alt-left"});
        let refused = planned(&[], arguments.clone()).unwrap_err();
        assert!(refused.contains("app::Back"), "{refused}");

        let mut taking = arguments;
        taking["take_over"] = json!(true);
        let mut user = Vec::new();
        planned(&user, taking)
            .unwrap()
            .apply(&shortcuts().defaults, &mut user);
        assert_eq!(live(&user, "app::Toggle"), ["ctrl-space", "alt-left"]);
        assert!(live(&user, "app::Back").is_empty());
    }

    #[test]
    fn a_change_replaces_the_old_keys_and_a_reset_brings_them_back() {
        let mut user = Vec::new();
        let replace = json!({"operation": "bind", "action": "app::Toggle", "keystrokes": "ctrl-j", "instead_of": "ctrl-space"});
        planned(&user, replace)
            .unwrap()
            .apply(&shortcuts().defaults, &mut user);
        assert_eq!(live(&user, "app::Toggle"), ["ctrl-j"]);

        let reset = json!({"operation": "reset", "action": "app::Toggle"});
        planned(&user, reset.clone())
            .unwrap()
            .apply(&shortcuts().defaults, &mut user);
        assert!(user.is_empty());
        assert!(planned(&user, reset).unwrap().changes_nothing());
    }

    #[test]
    fn what_is_already_so_writes_nothing() {
        let bind =
            json!({"operation": "bind", "action": "app::Toggle", "keystrokes": "ctrl-space"});
        assert!(planned(&[], bind).unwrap().changes_nothing());
    }

    #[test]
    fn bad_calls_are_refused() {
        let refused = [
            (
                json!({"operation": "bind", "action": "app::Nothing", "keystrokes": "f5"}),
                "no action",
            ),
            (
                json!({"operation": "bind", "action": "app::Create", "keystrokes": "f5"}),
                "parameters",
            ),
            (
                json!({"operation": "unbind", "action": "app::Toggle", "keystrokes": "f5"}),
                "not bound",
            ),
            (
                json!({"operation": "bind", "action": "app::Toggle"}),
                "`keystrokes` is needed",
            ),
            (
                json!({"operation": "bind", "action": "app::Toggle", "keystrokes": "a b c d e"}),
                "at most",
            ),
            (
                json!({"operation": "bind", "action": "app::Toggle", "keystrokes": "f5", "context": "A &&"}),
                "context",
            ),
            (json!({"action": "app::Toggle"}), "`operation`"),
        ];
        for (arguments, why) in refused {
            let error = planned(&[], arguments).unwrap_err();
            assert!(error.contains(why), "{why}: {error}");
        }
    }

    #[test]
    fn the_list_filters_and_answers_in_parts() {
        let now = shortcuts();
        let first = listed(&now, &json!({"limit": 2})).unwrap();
        assert_eq!(
            (first["total"].clone(), first["next_offset"].clone()),
            (json!(3), json!(2))
        );
        let unbound = listed(&now, &json!({"filter": "unbound"})).unwrap();
        assert_eq!(unbound["actions"][0]["action"], "app::Create");
        assert!(listed(&now, &json!({"filter": "odd"})).is_err());
    }
}
