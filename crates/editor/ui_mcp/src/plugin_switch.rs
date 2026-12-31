//! `plugins_set_enabled`: turn a plugin on or off for the open project, in the
//! `[plugins]` list of its `Pulsar.toml`.
//!
//! The list is read when a project is opened, so the running editor keeps the
//! plugins it has. The answer says so, and names the other plugins that go on or
//! off with this one: a plugin needs the contracts of others.
//!
//! It does not allow a project's own plugins (`<project>/extensions`) to run.
//! That stays with the person, in the Extensions window.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use pulsar_plugins::{PROJECT_FILE, PluginDescriptor, ProjectPlugins, Resolution};
use serde_json::{Value, json};

struct Args {
    plugin: String,
    enabled: bool,
    check_only: bool,
}

fn parse(arguments: &str) -> Result<Args, String> {
    let given: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let flag = |name: &str| match given.get(name) {
        None => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| format!("`{name}` must be true or false")),
    };
    Ok(Args {
        plugin: given
            .get("plugin")
            .and_then(Value::as_str)
            .ok_or("`plugin` must be the id of a plugin, as plugins_list gives it")?
            .to_owned(),
        enabled: flag("enabled")?.ok_or("`enabled` must be true or false")?,
        check_only: flag("check_only")?.unwrap_or(false),
    })
}

/// What turning a plugin on or off comes to.
#[derive(Debug)]
struct Switch {
    /// The new text of the project file; `None` when it says so already.
    text: Option<String>,
    /// The other plugins that go on with it.
    also_on: Vec<String>,
    /// The other plugins that go off with it, each with the reason.
    also_off: Vec<(String, String)>,
    after: Resolution,
}

/// Turn `plugin` on or off in `source`, the text of a project file. `resolve`
/// says which plugins a list comes to.
fn switch(
    source: &str,
    plugin: &str,
    enabled: bool,
    installed: &[PluginDescriptor],
    resolve: impl Fn(ProjectPlugins) -> Resolution,
) -> Result<Switch, String> {
    let descriptor = installed.iter().find(|it| it.id == plugin).ok_or_else(|| {
        format!(
            "no installed plugin has the id `{plugin}`. plugins_list gives the ids. A plugin of \
             the project itself is allowed and built in the Extensions window first"
        )
    })?;
    let listed = ProjectPlugins::parse(source).map_err(|error| {
        format!("{PROJECT_FILE} cannot be read, so nothing was changed: {error}")
    })?;
    let said = listed.says(plugin);
    let before = resolve(listed.clone());
    let after = resolve(listed.with(&[plugin], enabled));
    if enabled && !after.is_enabled(plugin) {
        return Err(format!(
            "it would stay off, so nothing was changed: {}",
            why_off(&after, plugin)
        ));
    }

    let says_so = said.unwrap_or(descriptor.enabled_by_default) == enabled
        && before.is_enabled(plugin) == enabled;
    let text = if says_so {
        None
    } else {
        let new = package_manager::switch_plugins(source, &[plugin.to_owned()], enabled)
            .map_err(|error| error.to_string())?;
        Some(new)
    };
    let others = |from: &Resolution, to: &Resolution| -> Vec<String> {
        to.enabled
            .difference(&from.enabled)
            .filter(|id| *id != plugin)
            .cloned()
            .collect()
    };
    Ok(Switch {
        text,
        also_on: others(&before, &after),
        also_off: others(&after, &before)
            .into_iter()
            .map(|id| {
                let why = why_off(&after, &id);
                (id, why)
            })
            .collect(),
        after,
    })
}

/// Why `plugin` is off in `resolution`.
fn why_off(resolution: &Resolution, plugin: &str) -> String {
    let own = resolution
        .problems
        .iter()
        .find(|problem| problem.consumer() == Some(plugin));
    own.map_or_else(
        || {
            "this project cannot have it on; it belongs to another project, or only plugins that \
             are now off had turned it on"
                .to_owned()
        },
        |problem| resolution.explain(problem),
    )
}

fn plugins_set_enabled(arguments: &str) -> ToolResult {
    match set_enabled(arguments) {
        Ok(told) => ToolResult::json(&told),
        Err(why) => ToolResult::error(why),
    }
}

fn set_enabled(arguments: &str) -> Result<Value, String> {
    let args = parse(arguments)?;
    let project = engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or("no project is open")?;
    let file = project.join(PROJECT_FILE);
    let source = read(&file)?;
    let switch = switch(
        &source,
        &args.plugin,
        args.enabled,
        pulsar_plugins::installed(),
        |list| pulsar_plugins::resolve_for_project(&project, list),
    )?;

    let write = switch.text.as_ref().filter(|_| !args.check_only);
    if let Some(text) = write {
        virtual_fs::save_file(&file, text.as_bytes())
            .map_err(|error| format!("{PROJECT_FILE} could not be written: {error:#}"))?;
    }
    let running = pulsar_plugins::active_resolution();
    let reopen = write.is_some()
        || (switch.text.is_none()
            && running.is_some_and(|running| running.enabled != switch.after.enabled));
    let also_off: Vec<Value> = switch
        .also_off
        .iter()
        .map(|(id, why)| json!({ "plugin": id, "why": why }))
        .collect();
    let mut told = json!({
        "plugin": args.plugin,
        "enabled": args.enabled,
        "written": write.is_some(),
        "also_turned_on": switch.also_on,
        "also_turned_off": also_off,
        "on_in_the_running_editor": pulsar_plugins::is_enabled(&args.plugin),
        "reopen_project": reopen,
    });
    if switch.text.is_none() {
        told["why"] = json!(format!("{PROJECT_FILE} comes to this already."));
    } else if args.check_only {
        told["why"] = json!("Only checked. Call again without check_only to write it.");
    }
    if reopen {
        told["note"] =
            json!("The running editor keeps its plugins until the project is opened again.");
    }
    Ok(told)
}

/// The text of the project file; empty when the project has none.
fn read(file: &Path) -> Result<String, String> {
    if matches!(virtual_fs::exists(file), Ok(false)) {
        return Ok(String::new());
    }
    virtual_fs::read_to_string(file)
        .map_err(|error| format!("{PROJECT_FILE} cannot be read: {error:#}"))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "plugins_set_enabled",
        title: "Turn a plugin on or off",
        description: "Turn an installed plugin on or off for the open project, in the [plugins] list of its Pulsar.toml; the rest of the file stays as it is. While a plugin is off, its classes, editors, asset types and tools are absent. It applies when the project is opened again: the running editor keeps the plugins it has (reopen_project says whether that is needed). Other plugins can go with it, because a plugin needs what others provide: also_turned_on and also_turned_off name them, with the reason. Call it with check_only first to see them without writing anything. Refused, and nothing is written, when no such plugin is installed, when it would stay off because something it needs is missing, or when Pulsar.toml has a mistake. It does not allow a project's own plugins to run: the user does that in the Extensions window. plugins_list gives the ids.",
        input_schema: r#"{"type":"object","properties":{"plugin":{"type":"string","description":"The plugin's id, as plugins_list gives it, for example pulsar.fog."},"enabled":{"type":"boolean","description":"true turns it on, false turns it off."},"check_only":{"type":"boolean","description":"Say what would change and write nothing (default false)."}},"required":["plugin","enabled"]}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: plugins_set_enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lights provide what fog needs; the tool is off by default.
    fn installed() -> Vec<PluginDescriptor> {
        [
            "id = \"p.lights\"\nname = \"Lights\"\nroot = \"lights\"\nenabled_by_default = true\n\
             provides = [{ id = \"p.lights.rows\", kind = \"buffer\", members = [\"k\"] }]",
            "id = \"p.fog\"\nname = \"Fog\"\nroot = \"fog\"\nenabled_by_default = true\n\
             requires = [{ id = \"p.lights.rows\" }]",
            "id = \"p.tool\"\nname = \"Tool\"\nroot = \"tool\"\nenabled_by_default = false",
        ]
        .map(|source| PluginDescriptor::parse(source).unwrap())
        .to_vec()
    }

    fn run(source: &str, plugin: &str, enabled: bool) -> Result<Switch, String> {
        let installed = installed();
        switch(source, plugin, enabled, &installed, |list| {
            pulsar_plugins::resolve(&installed, &list)
        })
    }

    #[test]
    fn a_plugin_goes_off_with_those_that_need_it_and_comes_back() {
        let source = "# mine\n[project]\nname = \"A\"\n";
        let off = run(source, "p.lights", false).unwrap();
        let text = off.text.unwrap();
        assert!(text.starts_with(source), "{text}");
        assert!(!off.after.is_enabled("p.lights"));
        assert!(off.also_on.is_empty());
        let [(fog, why)] = off.also_off.as_slice() else {
            panic!("{:?}", off.also_off)
        };
        assert_eq!(fog, "p.fog");
        assert!(why.contains("p.lights.rows"), "{why}");

        let on = run(&text, "p.lights", true).unwrap();
        assert_eq!(on.also_on, ["p.fog"]);
        assert!(on.also_off.is_empty() && on.text.is_some());
    }

    #[test]
    fn what_the_file_comes_to_already_is_not_written() {
        for (source, plugin, enabled) in [
            ("", "p.fog", true),
            ("", "p.tool", false),
            ("[plugins]\n\"p.tool\" = true\n", "p.tool", true),
            ("[plugins]\n\"p.fog\" = false\n", "p.fog", false),
        ] {
            let same = run(source, plugin, enabled).unwrap();
            assert_eq!(same.text, None, "{plugin} {enabled}");
        }
        assert!(run("", "p.tool", true).unwrap().text.is_some());
    }

    #[test]
    fn what_cannot_be_done_is_refused_with_the_reason() {
        let unknown = run("", "p.none", true).unwrap_err();
        assert!(unknown.contains("p.none"), "{unknown}");
        let needs = run("[plugins]\n\"p.lights\" = false\n", "p.fog", true).unwrap_err();
        assert!(needs.contains("p.lights"), "{needs}");
        let mistake = run("[plugins]\n\"p.fog\" = maybe\n", "p.fog", false).unwrap_err();
        assert!(mistake.contains(PROJECT_FILE), "{mistake}");
    }

    #[test]
    fn a_wrong_call_says_what_is_missing() {
        for (arguments, missing) in [
            ("{}", "plugin"),
            (r#"{"plugin":"p.fog"}"#, "enabled"),
            (r#"{"plugin":"p.fog","enabled":"no"}"#, "enabled"),
            (
                r#"{"plugin":"p.fog","enabled":true,"check_only":1}"#,
                "check_only",
            ),
        ] {
            let why = parse(arguments).err().unwrap();
            assert!(why.contains(missing), "{why}");
        }
    }
}
