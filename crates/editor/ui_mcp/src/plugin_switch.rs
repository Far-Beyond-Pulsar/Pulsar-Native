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
use std::sync::{Mutex, PoisonError};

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
    /// What is wrong only since then, though it turned nothing off: two plugins
    /// that provide the same.
    conflicts: Vec<String>,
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
        conflicts: after
            .problems
            .iter()
            .filter(|problem| problem.consumer().is_none() && !before.problems.contains(problem))
            .map(|problem| after.explain(problem))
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
        || "no plugin that is on needs it any more, or it belongs to another project".to_owned(),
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
    let installed = pulsar_plugins::installed();
    let resolve = |list| pulsar_plugins::resolve_for_project(&project, list);
    let running = pulsar_plugins::active_resolution();
    change(&project, &args, installed, resolve, running.as_ref())
}

/// Do what `args` ask for in the file of `project`, and tell what it comes to.
/// `running` is what the editor has on.
fn change(
    project: &Path,
    args: &Args,
    installed: &[PluginDescriptor],
    resolve: impl Fn(ProjectPlugins) -> Resolution,
    running: Option<&Resolution>,
) -> Result<Value, String> {
    let file = project.join(PROJECT_FILE);
    let planned = || {
        let source = read(&file)?;
        switch(&source, &args.plugin, args.enabled, installed, &resolve)
    };
    if args.check_only {
        return Ok(tell(args, &planned()?, false, running));
    }
    // Calls come side by side, and each has to read what the one before wrote.
    static WRITING: Mutex<()> = Mutex::new(());
    let _turn = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    package_manager::while_packages_rest(project, || {
        let switch = planned()?;
        if let Some(text) = &switch.text {
            virtual_fs::save_file(&file, text.as_bytes())
                .map_err(|error| format!("{PROJECT_FILE} could not be written: {error:#}"))?;
        }
        Ok(tell(args, &switch, switch.text.is_some(), running))
    })
    .map_err(|error| format!("nothing was changed: {error}"))?
}

fn tell(args: &Args, switch: &Switch, written: bool, running: Option<&Resolution>) -> Value {
    let reopen = running.is_none_or(|running| running.enabled != switch.after.enabled);
    let also_off: Vec<Value> = switch
        .also_off
        .iter()
        .map(|(id, why)| json!({ "plugin": id, "why": why }))
        .collect();
    let mut told = json!({
        "plugin": args.plugin,
        "enabled": args.enabled,
        "written": written,
        "also_turned_on": switch.also_on,
        "also_turned_off": also_off,
        "on_in_the_running_editor": running.is_none_or(|it| it.is_enabled(&args.plugin)),
        "reopen_project": reopen,
    });
    if !switch.conflicts.is_empty() {
        told["conflicts"] = json!(switch.conflicts);
    }
    if switch.text.is_none() {
        told["why"] = json!(format!("{PROJECT_FILE} comes to this already."));
    } else if args.check_only {
        told["why"] = json!("Only checked. Call again without check_only to write it.");
    }
    if reopen {
        told["note"] =
            json!("The running editor keeps its plugins until the project is opened again.");
    }
    told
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
        description: "Turn an installed plugin on or off for the open project, in the [plugins] list of its Pulsar.toml; the rest of the file stays as it is. While a plugin is off, its classes, editors, asset types and tools are absent. It applies when the project is opened again: the running editor keeps the plugins it has (reopen_project says whether that is needed, or with check_only whether it would be). Other plugins can go with it, because a plugin needs what others provide: also_turned_on and also_turned_off name them, with the reason, and conflicts tells of two plugins that would provide the same. Call it with check_only first to see them without writing anything. Refused, and nothing is written, when no such plugin is installed, when it would stay off because something it needs is missing, when Pulsar.toml has a mistake, or while a package is being installed or removed. It does not allow a project's own plugins to run: the user does that in the Extensions window. plugins_list gives the ids.",
        input_schema: r#"{"type":"object","properties":{"plugin":{"type":"string","description":"The plugin's id, as plugins_list gives it."},"enabled":{"type":"boolean","description":"true turns it on, false turns it off."},"check_only":{"type":"boolean","description":"Say what would change and write nothing (default false)."}},"required":["plugin","enabled"]}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: plugins_set_enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lights provide what mist needs; the tool is off by default.
    fn installed() -> Vec<PluginDescriptor> {
        [
            "id = \"p.lights\"\nname = \"Lights\"\nroot = \"lights\"\nenabled_by_default = true\n\
             provides = [{ id = \"p.lights.rows\", kind = \"buffer\", members = [\"k\"] }]",
            "id = \"p.mist\"\nname = \"Mist\"\nroot = \"mist\"\nenabled_by_default = true\n\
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
        let [(mist, why)] = off.also_off.as_slice() else {
            panic!("{:?}", off.also_off)
        };
        assert_eq!(mist, "p.mist");
        assert!(why.contains("p.lights.rows"), "{why}");

        let on = run(&text, "p.lights", true).unwrap();
        assert_eq!(on.also_on, ["p.mist"]);
        assert!(on.also_off.is_empty() && on.text.is_some());
    }

    #[test]
    fn a_second_plugin_that_provides_the_same_is_told_of() {
        let mut installed = installed();
        let mut lamps = installed[0].clone();
        lamps.id = "p.lamps".to_owned();
        lamps.enabled_by_default = false;
        installed.push(lamps);
        let both = switch("", "p.lamps", true, &installed, |list| {
            pulsar_plugins::resolve(&installed, &list)
        })
        .unwrap();
        let [told] = both.conflicts.as_slice() else {
            panic!("{:?}", both.conflicts)
        };
        assert!(
            told.contains("p.lamps") && told.contains("p.lights"),
            "{told}"
        );
        assert!(run("", "p.tool", true).unwrap().conflicts.is_empty());
    }

    struct Project(PathBuf);

    impl Project {
        fn new(name: &str, text: &str) -> Self {
            let folder = format!("plugin_switch_{name}_{}", std::process::id());
            let project = Self(std::env::temp_dir().join(folder));
            virtual_fs::create_dir_all(&project.0).unwrap();
            virtual_fs::write_file(&project.0.join(PROJECT_FILE), text.as_bytes()).unwrap();
            project
        }

        fn text(&self) -> String {
            virtual_fs::read_to_string(&self.0.join(PROJECT_FILE)).unwrap()
        }

        /// The answer of an editor that opened the project with an empty list.
        fn call(&self, plugin: &str, enabled: bool, check_only: bool) -> Value {
            let installed = installed();
            let resolve = |list| pulsar_plugins::resolve(&installed, &list);
            let running = resolve(ProjectPlugins::parse("").unwrap());
            let args = Args {
                plugin: plugin.to_owned(),
                enabled,
                check_only,
            };
            change(&self.0, &args, &installed, resolve, Some(&running)).unwrap()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            virtual_fs::delete_path(&self.0).ok();
        }
    }

    #[test]
    fn a_check_tells_the_same_and_writes_nothing() {
        let source = "[project]\r\nname = \"A\"\r\n";
        let project = Project::new("check", source);
        let mut checked = project.call("p.lights", false, true);
        assert_eq!(project.text(), source);
        assert_eq!(checked["written"], false);
        assert_eq!(checked["reopen_project"], true);

        let written = project.call("p.lights", false, false);
        assert!(project.text().starts_with(source));
        assert!(project.text().contains("\"p.lights\" = false"));
        assert_eq!(written["on_in_the_running_editor"], true);
        checked.as_object_mut().unwrap().remove("why");
        checked["written"] = json!(true);
        assert_eq!(checked, written);

        // Back to what the editor has on.
        let back = project.call("p.lights", true, false);
        assert_eq!(back["written"], true);
        assert_eq!(back["reopen_project"], false);
        assert_eq!(
            virtual_fs::exists(&project.0.join(".pulsar")).ok(),
            Some(false)
        );
    }

    #[test]
    fn calls_at_once_lose_nothing() {
        let project = Project::new("at_once", "");
        std::thread::scope(|scope| {
            for (plugin, enabled) in [("p.lights", false), ("p.mist", false), ("p.tool", true)] {
                let project = &project;
                scope.spawn(move || project.call(plugin, enabled, false));
            }
        });
        let list = ProjectPlugins::parse(&project.text()).unwrap();
        assert_eq!(list.says("p.lights"), Some(false));
        assert_eq!(list.says("p.mist"), Some(false));
        assert_eq!(list.says("p.tool"), Some(true));
    }

    #[test]
    fn what_the_file_comes_to_already_is_not_written() {
        for (source, plugin, enabled) in [
            ("", "p.mist", true),
            ("", "p.tool", false),
            ("[plugins]\n\"p.tool\" = true\n", "p.tool", true),
            ("[plugins]\n\"p.mist\" = false\n", "p.mist", false),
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
        let needs = run("[plugins]\n\"p.lights\" = false\n", "p.mist", true).unwrap_err();
        assert!(needs.contains("p.lights"), "{needs}");
        let mistake = run("[plugins]\n\"p.mist\" = maybe\n", "p.mist", false).unwrap_err();
        assert!(mistake.contains(PROJECT_FILE), "{mistake}");
    }

    #[test]
    fn a_wrong_call_says_what_is_missing() {
        for (arguments, missing) in [
            ("{}", "plugin"),
            (r#"{"plugin":"p.mist"}"#, "enabled"),
            (r#"{"plugin":"p.mist","enabled":"no"}"#, "enabled"),
            (
                r#"{"plugin":"p.mist","enabled":true,"check_only":1}"#,
                "check_only",
            ),
        ] {
            let why = parse(arguments).err().unwrap();
            assert!(why.contains(missing), "{why}");
        }
    }
}
