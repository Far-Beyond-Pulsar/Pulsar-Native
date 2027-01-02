//! The MCP tools `settings_list` and `settings_set`.
//!
//! Both read the settings database and repeat nothing of what a setting's
//! registration says. Settings are closed: `settings_set` changes only one
//! that carries `pulsar_settings::project::TAG_TOOL_WRITABLE`, and saves that
//! value alone, so that what a person changed in an open settings window and
//! did not save stays unsaved. A secret (`is_secret`) is never answered or
//! changed.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use engine_state::{
    global_config, ConfigValue, FieldType, GlobalSettings, ProjectSettings, SettingInfo, NS_EDITOR,
    NS_PROJECT,
};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use pulsar_settings::plugin::NS as NS_PLUGIN;
use pulsar_settings::project::{rendering, TAG_SECRET, TAG_TOOL_WRITABLE};
use serde_json::{json, Map, Value};

use crate::utils::model::SettingId;
use crate::utils::store;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
/// How long the UI thread has to begin the change.
const UI_WAIT: Duration = Duration::from_secs(10);
/// How long the save has, which waits behind the saves asked for before it.
const SAVE_WAIT: Duration = Duration::from_secs(30);

fn has_tag(info: &SettingInfo, tag: &str) -> bool {
    info.tags.iter().any(|t| t == tag)
}

/// A value a tool neither answers nor changes: one tagged `TAG_SECRET`, or an
/// editor setting kept in the credential store.
fn is_secret(info: &SettingInfo) -> bool {
    has_tag(info, TAG_SECRET)
        || (info.namespace == NS_EDITOR
            && pulsar_settings::editor::is_secret(&info.owner, &info.key))
}

/// Whether `settings_set` may change the setting.
fn is_open(info: &SettingInfo) -> bool {
    has_tag(info, TAG_TOOL_WRITABLE) && !info.read_only && !is_secret(info)
}

fn name_of(namespace: &str, owner: &str, key: &str) -> String {
    format!("{namespace}/{owner}/{key}")
}

/// A config value as a tool writes it. A colour is `#rrggbbaa`.
fn to_json(value: &ConfigValue) -> Value {
    match value {
        ConfigValue::Bool(on) => json!(on),
        ConfigValue::Int(number) => json!(number),
        ConfigValue::Float(number) => json!(number),
        ConfigValue::String(text) => json!(text),
        ConfigValue::Color(c) => json!(format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)),
        ConfigValue::Array(items) => Value::Array(items.iter().map(to_json).collect()),
    }
}

fn colour(text: &str) -> Option<ConfigValue> {
    let hex = text.strip_prefix('#')?;
    if !hex.is_ascii() || !(hex.len() == 6 || hex.len() == 8) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some(ConfigValue::Color(engine_state::Color {
        r: channel(0)?,
        g: channel(2)?,
        b: channel(4)?,
        a: if hex.len() == 8 { channel(6)? } else { 255 },
    }))
}

/// `given` as a value of `info`'s type, within what its registration allows.
fn value_for(info: &SettingInfo, given: &Value) -> Result<ConfigValue, String> {
    let (wanted, value) = match &info.default_value {
        ConfigValue::Bool(_) => ("true or false", given.as_bool().map(ConfigValue::Bool)),
        ConfigValue::Int(_) => ("a whole number", given.as_i64().map(ConfigValue::Int)),
        ConfigValue::Float(_) => ("a number", given.as_f64().map(ConfigValue::Float)),
        ConfigValue::String(_) => (
            "text",
            given.as_str().map(|s| ConfigValue::String(s.to_owned())),
        ),
        ConfigValue::Color(_) => (
            "a colour, `#rrggbb` or `#rrggbbaa`",
            given.as_str().and_then(colour),
        ),
        ConfigValue::Array(_) => return Err("this tool does not set lists".to_owned()),
    };
    let value = value.ok_or_else(|| format!("`value` must be {wanted}"))?;

    let number = match &value {
        ConfigValue::Int(n) => Some(*n as f64),
        ConfigValue::Float(n) => Some(*n),
        _ => None,
    };
    let (min, max) = match &info.field_type {
        Some(FieldType::NumberInput { min, max, .. }) => (*min, *max),
        Some(FieldType::Slider { min, max, .. }) => (Some(*min), Some(*max)),
        _ => (None, None),
    };
    if let Some(number) = number {
        if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
            let bound = |b: Option<f64>| b.map_or_else(|| "any".to_owned(), |b| b.to_string());
            return Err(format!(
                "`value` must be from {} to {}",
                bound(min),
                bound(max)
            ));
        }
    }
    // A rendering group's number field is a whole number, stored as a float.
    if info.namespace == NS_PROJECT
        && rendering::is_group(&info.owner)
        && matches!(info.field_type, Some(FieldType::NumberInput { .. }))
        && number.is_some_and(|number| number.fract() != 0.0)
    {
        return Err("`value` must be a whole number".to_owned());
    }
    if let Some(FieldType::Dropdown { options }) = &info.field_type {
        let chosen = match &value {
            ConfigValue::String(text) => text.clone(),
            other => to_json(other).to_string(),
        };
        if !options.iter().any(|o| o.value == chosen) {
            let choices: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
            return Err(format!("`value` must be one of {choices:?}"));
        }
    }
    Ok(value)
}

/// One setting as `settings_list` answers it.
fn described(info: &SettingInfo) -> Value {
    let cfg = global_config();
    let id = SettingId::of(info);
    let mut out = Map::new();
    out.insert("namespace".into(), json!(info.namespace));
    out.insert("owner".into(), json!(info.owner));
    out.insert("key".into(), json!(info.key));
    if let Some(label) = &info.label {
        out.insert("label".into(), json!(label));
    }
    out.insert("description".into(), json!(info.description));
    out.insert("writable".into(), json!(is_open(info)));
    if info.requires_restart() {
        out.insert("requires_restart".into(), json!(true));
    }
    if is_secret(info) {
        out.insert("value_withheld".into(), json!(true));
    } else {
        let value = store::read(&id).unwrap_or_else(|| info.current_value.clone());
        out.insert("value".into(), to_json(&value));
        out.insert("default".into(), to_json(&info.default_value));
    }
    match &info.field_type {
        Some(FieldType::Dropdown { options }) => {
            let choices: Vec<Value> = options
                .iter()
                .map(|o| json!({ "value": o.value, "label": o.label }))
                .collect();
            out.insert("choices".into(), Value::Array(choices));
        }
        Some(FieldType::NumberInput { min, max, .. }) => {
            if let Some(min) = min {
                out.insert("min".into(), json!(min));
            }
            if let Some(max) = max {
                out.insert("max".into(), json!(max));
            }
        }
        Some(FieldType::Slider { min, max, .. }) => {
            out.insert("min".into(), json!(min));
            out.insert("max".into(), json!(max));
        }
        _ => {}
    }
    if let Some((choice, option)) = store::given_by(&id) {
        out.insert("set_by".into(), json!(format!("{choice}: {option}")));
    }
    if let Some(note) =
        pulsar_settings::project::no_effect_note(cfg, &info.namespace, &info.owner, &info.key)
    {
        out.insert("in_effect".into(), json!(false));
        out.insert("note".into(), json!(note));
    }
    Value::Object(out)
}

/// Every registered setting, by namespace, owner and declaration order.
fn all_settings() -> Vec<SettingInfo> {
    let cfg = global_config();
    let mut owners = cfg.list_all_owners();
    owners.sort();
    owners
        .into_iter()
        .filter(|(ns, _)| [NS_EDITOR, NS_PROJECT, NS_PLUGIN].contains(&ns.as_str()))
        .flat_map(|(ns, owner)| {
            let mut settings = cfg.list_settings(&ns, &owner.join("/")).unwrap_or_default();
            settings.sort_by_key(|info| info.order);
            settings
        })
        .collect()
}

fn list(arguments: &Value) -> Result<Value, String> {
    let text = |name: &str| arguments.get(name).and_then(Value::as_str);
    let flag = |name: &str| arguments.get(name).and_then(Value::as_bool) == Some(true);
    let count = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_u64)
            .map(|n| n as usize)
    };
    let namespace = text("namespace");
    let owner = text("owner");
    let query = text("query").map(str::to_lowercase);
    let (writable_only, changed_only) = (flag("writable_only"), flag("changed_only"));
    let offset = count("offset").unwrap_or(0);
    let limit = count("limit").unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let found: Vec<SettingInfo> = all_settings()
        .into_iter()
        .filter(|info| namespace.is_none_or(|n| info.namespace == n))
        .filter(|info| owner.is_none_or(|o| info.owner == o))
        .filter(|info| !writable_only || is_open(info))
        .filter(|info| !changed_only || store::is_changed(&SettingId::of(info)))
        .filter(|info| {
            query.as_deref().is_none_or(|query| {
                [
                    info.owner.as_str(),
                    info.key.as_str(),
                    info.label.as_deref().unwrap_or(""),
                    info.description.as_str(),
                ]
                .iter()
                .any(|part| part.to_lowercase().contains(query))
            })
        })
        .collect();
    let total = found.len();
    let page: Vec<Value> = found
        .iter()
        .skip(offset)
        .take(limit)
        .map(described)
        .collect();
    let mut answer = json!({
        "total": total,
        "offset": offset,
        "project_open": engine_state::get_project_path().is_some(),
        "settings": page,
    });
    let next = offset.saturating_add(limit);
    if next < total {
        answer["next_offset"] = json!(next);
    }
    Ok(answer)
}

/// The settings whose stored values a write of `id` can change: `id` itself
/// and, for a setting of a rendering group, the choices it follows and what
/// follows them.
fn touched(id: &SettingId) -> Vec<SettingId> {
    let mut places = vec![id.clone()];
    if id.namespace == NS_PROJECT {
        let held = rendering::Held::of(global_config(), &id.owner, &[id.key.as_str()]);
        for (owner, key) in held.places() {
            if owner != id.owner || key != id.key {
                places.push(SettingId {
                    namespace: NS_PROJECT.to_owned(),
                    owner: owner.to_owned(),
                    key: key.to_owned(),
                });
            }
        }
    }
    places
}

/// What a change in memory did: what it can have moved, and how to put it back.
struct Applied {
    /// The setting first.
    places: Vec<SettingId>,
    before: store::Before,
}

/// Change the value in memory and show it in the open settings windows.
fn apply(id: &SettingId, value: ConfigValue, cx: &mut gpui::App) -> Result<Applied, String> {
    let places = touched(id);
    let screens = crate::window::open_screens(cx);
    for place in &places {
        if screens
            .iter()
            .any(|screen| screen.read(cx).has_unsaved(place))
        {
            return Err(format!(
                "a person has an unsaved change of {} in an open settings window, so nothing was \
                 changed; ask them to save or discard it",
                name_of(&place.namespace, &place.owner, &place.key)
            ));
        }
    }
    let before = store::Before::of(id);
    store::write(id, value)?;
    refresh(&places, &screens, cx);
    Ok(Applied { places, before })
}

fn refresh(
    changed: &[SettingId],
    screens: &[gpui::Entity<crate::SettingsScreen>],
    cx: &mut gpui::App,
) {
    for place in changed {
        for screen in screens {
            screen.update(cx, |screen, cx| screen.changed_elsewhere(place, cx));
        }
        crate::handlers::applied(place, cx);
    }
}

/// Write the setting, the first of `places`, to its file, with what its value
/// needs to count. Returns what was written.
fn save(places: &[SettingId], project: Option<PathBuf>) -> Result<Vec<SettingId>, String> {
    let Some(first) = places.first() else {
        return Ok(Vec::new());
    };
    let only = vec![first.clone()];
    let error = |error: anyhow::Error| format!("{error:#}");
    match first.namespace.as_str() {
        NS_EDITOR => GlobalSettings::new()
            .save_owner_keys(&first.owner, &[first.key.as_str()])
            .map(|()| only)
            .map_err(error),
        NS_PLUGIN => engine_state::plugin_settings::save_key(&first.owner, &first.key)
            .map(|()| only)
            .map_err(error),
        _ => {
            let project = project
                .as_deref()
                .and_then(ProjectSettings::new)
                .ok_or("the project's folder cannot be opened")?;
            let place = |id: &SettingId| (id.owner.clone(), id.key.clone());
            let with: Vec<(String, String)> = places.iter().skip(1).map(place).collect();
            let saved = project.save_keys(place(first), &with).map_err(error)?;
            Ok(saved
                .into_iter()
                .map(|(owner, key)| SettingId {
                    namespace: NS_PROJECT.to_owned(),
                    owner,
                    key,
                })
                .collect())
        }
    }
}

/// Find the setting and check that a tool may change it.
fn writable(namespace: &str, owner: &str, key: &str) -> Result<SettingInfo, String> {
    let name = name_of(namespace, owner, key);
    let info = global_config()
        .list_settings(namespace, owner)
        .and_then(|settings| settings.into_iter().find(|info| info.key == key))
        .ok_or_else(|| {
            format!("there is no setting {name}; nothing was changed. settings_list lists them.")
        })?;
    if !is_open(&info) {
        return Err(format!(
            "{name} is not open to tools, so nothing was changed. A person can change it in the \
             settings window."
        ));
    }
    Ok(info)
}

fn set(arguments: &Value) -> Result<Value, String> {
    let text = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("`{name}` is needed, as text; nothing was changed"))
    };
    let (namespace, owner, key) = (text("namespace")?, text("owner")?, text("key")?);
    let info = writable(namespace, owner, key)?;
    let given = arguments
        .get("value")
        .ok_or("`value` is needed; nothing was changed")?;
    let value = value_for(&info, given).map_err(|e| format!("{e}; nothing was changed"))?;
    let project = engine_state::get_project_path().map(PathBuf::from);
    if namespace != NS_EDITOR && project.is_none() {
        return Err("no project is open, so nothing was changed".to_owned());
    }

    let id = SettingId::of(&info);
    let applying = id.clone();
    let applied = ui_common::ui_call::call(UI_WAIT, move |cx| apply(&applying, value, cx))??;

    let (reply, saved) = mpsc::channel();
    let places = applied.places.clone();
    drop(editor_task_queue::writes::write(
        "Save a setting",
        move || {
            let _ = reply.send(save(&places, project));
        },
    ));
    let outcome = match saved.recv_timeout(SAVE_WAIT) {
        Ok(outcome) => outcome,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            return Err(format!(
                "the value is changed but was not saved within {} s; the save still waits",
                SAVE_WAIT.as_secs()
            ))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("the save did not finish".to_owned()),
    };
    let written = match outcome {
        Ok(written) => written,
        Err(error) => {
            let Applied { places, before } = applied;
            let undone = ui_common::ui_call::call(UI_WAIT, move |cx| {
                before.restore();
                let screens = crate::window::open_screens(cx);
                refresh(&places, &screens, cx);
            });
            return Err(match undone {
                Ok(()) => format!("not saved, so nothing was changed: {error}"),
                Err(why) => format!(
                    "not saved: {error}. The old value could not be put back ({why}), so the \
                     editor holds the new one unsaved."
                ),
            });
        }
    };

    let mut answer = described(
        &global_config()
            .list_settings(&id.namespace, &id.owner)
            .and_then(|settings| settings.into_iter().find(|i| i.key == id.key))
            .unwrap_or(info),
    );
    answer["saved"] = json!(written
        .iter()
        .map(|id| name_of(&id.namespace, &id.owner, &id.key))
        .collect::<Vec<_>>());
    Ok(answer)
}

fn answer(tool: &str, arguments: &str, run: fn(&Value) -> Result<Value, String>) -> ToolResult {
    let parsed = if arguments.trim().is_empty() {
        Ok(json!({}))
    } else {
        serde_json::from_str::<Value>(arguments)
    };
    let result = match parsed {
        Ok(arguments) => run(&arguments),
        Err(error) => Err(format!("the arguments are not JSON: {error}")),
    };
    match result {
        Ok(value) => ToolResult::json(&value),
        Err(message) => ToolResult::error(format!("{tool}: {message}")),
    }
}

fn settings_list(arguments: &str) -> ToolResult {
    answer("settings_list", arguments, list)
}

fn settings_set(arguments: &str) -> ToolResult {
    answer("settings_set", arguments, set)
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "settings_list",
        title: "List settings",
        description: "List the editor's, the open project's and its plugins' settings, as the settings windows hold them, with each one's value, default, choices or range, and whether settings_set may change it (`writable`). `set_by` names a choice that gives the value now, and `in_effect: false` with a `note` says that another setting makes it do nothing. Some values are withheld. The Game page's keys of the project file and this copy's sync mode are not settings of this list. Answers `total` and, when there is more, `next_offset`.",
        input_schema: r#"{"type":"object","additionalProperties":false,"properties":{"namespace":{"type":"string","enum":["editor","project","plugin"],"description":"Only the editor's, the project's or the plugins' settings."},"owner":{"type":"string","description":"Only one group, by its `owner`, such as rendering."},"query":{"type":"string","description":"Only settings whose owner, key, label or description contain this text."},"writable_only":{"type":"boolean","description":"Only those settings_set may change."},"changed_only":{"type":"boolean","description":"Only those that differ from their default."},"offset":{"type":"integer","minimum":0,"description":"How many to skip."},"limit":{"type":"integer","minimum":1,"maximum":200,"description":"How many to answer, 50 if not given."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: settings_list,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "settings_set",
        title: "Change a setting",
        description: "Change one setting that settings_list marks `writable`, and save it. Only that value is saved, with any choice or other setting the change had to move for it to count; `saved` names them all. What a person changed in an open settings window and did not save stays unsaved, and a setting they changed there is refused. There is no undo step: to go back, set the old value again. A setting with `requires_restart` takes effect when the editor starts again.",
        input_schema: r#"{"type":"object","additionalProperties":false,"required":["namespace","owner","key","value"],"properties":{"namespace":{"type":"string","enum":["editor","project","plugin"],"description":"As settings_list answers it."},"owner":{"type":"string","description":"As settings_list answers it."},"key":{"type":"string","description":"As settings_list answers it."},"value":{"type":["boolean","number","string"],"description":"The new value, of the type the setting has. A colour is #rrggbb or #rrggbbaa."}}}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: settings_set,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_state::{DropdownOption, NamespaceSchema, SchemaEntry};

    /// A group of the editor namespace for one test, with an open and a closed
    /// setting and a secret.
    fn register(owner: &str) {
        let schema = NamespaceSchema::new("Tool test", "")
            .setting(
                "open",
                SchemaEntry::new("An open number", 5_i64)
                    .tag(TAG_TOOL_WRITABLE)
                    .field_type(FieldType::NumberInput {
                        min: Some(1.0),
                        max: Some(9.0),
                        step: Some(1.0),
                    }),
            )
            .setting(
                "choice",
                SchemaEntry::new("An open choice", "a")
                    .tag(TAG_TOOL_WRITABLE)
                    .field_type(FieldType::Dropdown {
                        options: vec![DropdownOption::new("A", "a"), DropdownOption::new("B", "b")],
                    }),
            )
            .setting("closed", SchemaEntry::new("A closed one", false))
            .setting(
                "key",
                SchemaEntry::new("A key", "hidden-value").tag(TAG_SECRET),
            );
        global_config()
            .register(NS_EDITOR, owner, schema)
            .expect("a new owner");
    }

    #[test]
    fn a_closed_or_missing_setting_is_refused() {
        register("tool_test_closed");
        let closed = writable(NS_EDITOR, "tool_test_closed", "closed").unwrap_err();
        assert!(closed.contains("not open to tools"), "{closed}");
        let missing = writable(NS_EDITOR, "tool_test_closed", "nothing").unwrap_err();
        assert!(missing.contains("no setting"), "{missing}");
        assert!(writable(NS_EDITOR, "tool_test_closed", "open").is_ok());
    }

    #[test]
    fn a_value_is_held_to_the_registrations_type_range_and_choices() {
        register("tool_test_values");
        let open = writable(NS_EDITOR, "tool_test_values", "open").unwrap();
        assert_eq!(value_for(&open, &json!(9)), Ok(ConfigValue::Int(9)));
        for refused in [json!(10), json!(0), json!(2.5), json!("3")] {
            assert!(value_for(&open, &refused).is_err(), "{refused}");
        }
        let choice = writable(NS_EDITOR, "tool_test_values", "choice").unwrap();
        assert!(value_for(&choice, &json!("b")).is_ok());
        assert!(value_for(&choice, &json!("c")).is_err());
    }

    #[test]
    fn the_list_answers_in_parts_and_withholds_secrets() {
        register("tool_test_list");
        let first = list(&json!({ "owner": "tool_test_list", "limit": 2 })).unwrap();
        assert_eq!(first["total"], 4);
        assert_eq!(first["next_offset"], 2);
        let all = list(&json!({ "owner": "tool_test_list" })).unwrap();
        assert!(!all.to_string().contains("hidden-value"), "{all}");
        let writable = list(&json!({ "owner": "tool_test_list", "writable_only": true })).unwrap();
        assert_eq!(writable["total"], 2);
    }

    /// A secret of the credential store carries no tag, and is closed all the
    /// same.
    #[test]
    fn a_stored_secret_is_neither_answered_nor_changed() {
        use pulsar_settings::editor::nebula::{OWNER, SUBMIT_KEY};

        engine_state::register_default_settings();
        global_config()
            .owner_handle(NS_EDITOR, OWNER)
            .expect("the build cluster's settings")
            .set(SUBMIT_KEY, ConfigValue::String("hidden-submit-key".into()))
            .expect("text");
        let all = list(&json!({ "namespace": NS_EDITOR, "owner": OWNER })).unwrap();
        assert!(all.to_string().contains(SUBMIT_KEY), "{all}");
        assert!(!all.to_string().contains("hidden-submit-key"), "{all}");
        let refused = writable(NS_EDITOR, OWNER, SUBMIT_KEY).unwrap_err();
        assert!(refused.contains("not open to tools"), "{refused}");
        assert!(!refused.contains("hidden-submit-key"), "{refused}");
    }

    #[test]
    fn a_colour_reads_back_as_it_was_written() {
        let value = colour("#10a0ff80").unwrap();
        assert_eq!(to_json(&value), json!("#10a0ff80"));
        assert_eq!(to_json(&colour("#102030").unwrap()), json!("#102030ff"));
        assert_eq!(colour("#12345"), None);
        assert_eq!(colour("red"), None);
    }

    /// The MCP server's own settings and program paths are never open.
    #[test]
    fn program_paths_and_the_servers_settings_are_closed() {
        engine_state::register_default_settings();
        for info in all_settings() {
            if info.namespace == NS_EDITOR && info.owner == pulsar_settings::editor::mcp::OWNER {
                assert!(!has_tag(&info, TAG_TOOL_WRITABLE), "{}", info.key);
            }
            if matches!(
                info.field_type,
                Some(FieldType::PathSelector { directory: false })
            ) {
                assert!(!has_tag(&info, TAG_TOOL_WRITABLE), "{}", info.key);
            }
        }
    }
}
