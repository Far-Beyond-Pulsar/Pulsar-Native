//! Project settings: the project, graphics, renderer device, rendering, simulation, localization, streaming, multiplayer, platform quality and crash report groups.
//! `register_all` adds them to a `ConfigManager`.

pub mod crash_reports;
pub mod general;
pub mod graphics;
pub mod localization;
pub mod multiplayer;
pub mod platform_quality;
pub mod renderer_device;
pub mod rendering;
pub mod residency;
pub mod scenery;
pub mod simulation;
pub mod streaming;
mod watch;

pub use scenery::SceneryDistance;
pub use streaming::StreamingPolicy;
pub use watch::Watch;

use pulsar_config::ConfigManager;

/// A plugin's project settings namespace (the meshes' `project.virtual_geometry`):
/// registered with the rest, while the plugin is enabled. The plugin's
/// root crate submits one; this crate names no plugin's settings.
pub struct ProjectSettingsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"meshes.import"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    pub register: fn(&'static ConfigManager),
}

impl pulsar_plugins::Contribution for ProjectSettingsRegistration {
    const CATEGORY: &'static str = "settings.project";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ProjectSettingsRegistration);

pub fn register_all(cfg: &'static ConfigManager) {
    crash_reports::register(cfg);
    general::register(cfg);
    graphics::register(cfg);
    rendering::register(cfg);
    platform_quality::register(cfg);
    multiplayer::register(cfg);
    renderer_device::register(cfg);
    simulation::register(cfg);
    localization::register(cfg);
    streaming::register(cfg);
    for registration in pulsar_plugins::registered::<ProjectSettingsRegistration>() {
        let before = owners(cfg);
        (registration.register)(cfg);
        for owner in owners(cfg).difference(&before) {
            record_origin(owner, registration.origin);
        }
    }
}

fn owners(cfg: &ConfigManager) -> std::collections::BTreeSet<String> {
    cfg.list_owners(NS)
        .into_iter()
        .map(|owner| owner.join("/"))
        .collect()
}

/// The namespace of every project setting.
pub const NS: &str = "project";

static ORIGINS: std::sync::LazyLock<
    std::sync::RwLock<std::collections::BTreeMap<String, &'static str>>,
> = std::sync::LazyLock::new(Default::default);

/// Remember that a plugin's registration added project owner `owner`. An
/// engine crate's own registration (`pulsar_plugins::engine_origin!`, such as
/// the Texture Quality settings of `helio_component`) is not a plugin's: its
/// owner stays one of the engine's pages.
pub(crate) fn record_origin(owner: &str, origin: &'static str) {
    if origin.starts_with(pulsar_plugins::ENGINE_ORIGIN_PREFIX) {
        return;
    }
    if let Ok(mut origins) = ORIGINS.write() {
        origins.insert(owner.to_string(), origin);
    }
}

/// The package whose registration added the project settings owner `owner`
/// (`pulsar_plugins::origin!()` of a plugin), or `None` for the engine's own
/// project settings. The Project Settings window files a plugin's owners
/// under that plugin.
pub fn owner_origin(owner: &str) -> Option<&'static str> {
    ORIGINS.read().ok()?.get(owner).copied()
}

/// A tag on a setting that makes its control editable only while a sibling
/// setting of the same owner has a value: `enabled_when:<key>=<value>`
/// (`enabled_when:preset=custom`); several values joined by `|` are alternatives
/// (`enabled_when:mode=a|b`). The settings window shows the value as text
/// otherwise. A setting with no such tag is always editable.
pub const ENABLED_WHEN_PREFIX: &str = "enabled_when:";

/// A tag on a setting few people need: a settings window keeps it apart from
/// the page's other settings.
pub const TAG_ADVANCED: &str = "advanced";

/// A tag on a setting that is the developer's and no part of the game, such as
/// a folder of their machine or the account they upload with: the packager
/// leaves it out of the settings it ships.
pub const TAG_NOT_SHIPPED: &str = "not_shipped";

/// A tag on a setting whose change shows only after some seconds (the renderer
/// is rebuilt while the old one keeps drawing).
pub const TAG_TAKES_A_MOMENT: &str = "takes_a_moment";

/// A tag that opens a setting to tools: only a setting that carries it may be
/// changed by one (the MCP tools `settings_set` and
/// `level_editor_set_session_setting`). Settings are closed without it.
/// Program paths and their arguments, the MCP server's own settings and the
/// approval rules never carry it.
pub const TAG_TOOL_WRITABLE: &str = "tool_writable";

/// A tag on a setting whose value can hold a secret, such as a key in a
/// language server's options: no tool is given the value.
pub const TAG_SECRET: &str = "secret";

/// A tag that puts a setting on a tab of its page: `tab:Language server`.
/// Settings without one share the page's first tab. A page shows tabs only
/// when it has more than one.
pub const TAB_PREFIX: &str = "tab:";

/// The tab `tags` name ([`TAB_PREFIX`]).
pub fn tab_of(tags: &[String]) -> Option<&str> {
    tags.iter().find_map(|tag| tag.strip_prefix(TAB_PREFIX))
}

/// A tag that says what a number counts: `unit:display pixels`.
pub const UNIT_PREFIX: &str = "unit:";

/// The unit `tags` name ([`UNIT_PREFIX`]).
pub fn unit_of(tags: &[String]) -> Option<&str> {
    tags.iter().find_map(|tag| tag.strip_prefix(UNIT_PREFIX))
}

/// Whether a setting with `tags` is editable now: every
/// [`ENABLED_WHEN_PREFIX`] tag names a sibling key whose current value (text,
/// from `read`) is the one it asks for. A sibling that cannot be read does not
/// disable the setting.
pub fn enabled_by_siblings(tags: &[String], read: impl Fn(&str) -> Option<String>) -> bool {
    unmet_condition(tags, read).is_none()
}

/// The first [`ENABLED_WHEN_PREFIX`] condition of `tags` that does not hold, as
/// (sibling key, wanted values joined by `|`, its value now).
fn unmet_condition(
    tags: &[String],
    read: impl Fn(&str) -> Option<String>,
) -> Option<(&str, &str, String)> {
    tags.iter()
        .filter_map(|tag| tag.strip_prefix(ENABLED_WHEN_PREFIX))
        .filter_map(|condition| condition.split_once('='))
        .find_map(|(key, wanted)| {
            let value = read(key)?;
            (!wanted.split('|').any(|one| one == value)).then_some((key, wanted, value))
        })
}

/// Whether `namespace/owner/key` is registered and open to tools
/// ([`TAG_TOOL_WRITABLE`]).
pub fn tool_writable(
    cfg: &pulsar_config::ConfigManager,
    namespace: &str,
    owner: &str,
    key: &str,
) -> bool {
    cfg.list_settings(namespace, owner).is_some_and(|settings| {
        settings
            .iter()
            .any(|info| info.key == key && info.tags.iter().any(|tag| tag == TAG_TOOL_WRITABLE))
    })
}

/// What to say where `namespace/owner/key` is set while it has no effect: the
/// sibling setting it waits for, by its label (`None`: it takes effect).
pub fn no_effect_note(
    cfg: &pulsar_config::ConfigManager,
    namespace: &str,
    owner: &str,
    key: &str,
) -> Option<String> {
    use pulsar_config::{ConfigValue, FieldType};
    let settings = cfg.list_settings(namespace, owner)?;
    let tags = &settings.iter().find(|info| info.key == key)?.tags;
    let read = |key: &str| {
        let value = (namespace == rendering::NS)
            .then(|| rendering::in_effect(cfg, owner, key))
            .flatten()
            .or_else(|| cfg.get(namespace, owner, key).ok())?;
        match value {
            ConfigValue::String(text) => Some(text),
            ConfigValue::Bool(on) => Some(on.to_string()),
            ConfigValue::Int(number) => Some(number.to_string()),
            _ => None,
        }
    };
    let (sibling, wanted, value) = unmet_condition(tags, read)?;
    let sibling_info = settings.iter().find(|info| info.key == sibling);
    let name = sibling_info
        .and_then(|info| info.label.as_deref())
        .unwrap_or(sibling);
    let option = |value: &str| match sibling_info.and_then(|info| info.field_type.as_ref()) {
        Some(FieldType::Dropdown { options }) => options
            .iter()
            .find(|o| o.value == value)
            .map_or_else(|| value.to_owned(), |o| o.label.clone()),
        _ => value.to_owned(),
    };
    let wanted: Vec<String> = wanted.split('|').map(option).collect();
    Some(format!(
        "No effect while {name} is {}. It applies while {name} is {}.",
        option(&value),
        wanted.join(" or ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_editable_only_while_its_sibling_has_the_wanted_value() {
        let tags = vec![
            "other".to_string(),
            format!("{ENABLED_WHEN_PREFIX}preset=custom"),
        ];
        let with =
            |preset: &'static str| move |key: &str| (key == "preset").then(|| preset.to_string());
        assert!(enabled_by_siblings(&tags, with("custom")));
        assert!(!enabled_by_siblings(&tags, with("high")));
        assert!(
            enabled_by_siblings(&[], with("high")),
            "no tag, always editable"
        );
        assert!(
            enabled_by_siblings(&tags, |_| None),
            "an unreadable sibling disables nothing"
        );
    }

    #[test]
    fn alternatives_joined_by_a_bar_enable_on_any_of_them() {
        let tags = vec![format!("{ENABLED_WHEN_PREFIX}mode=a|b")];
        let with = |mode: &'static str| move |key: &str| (key == "mode").then(|| mode.to_string());
        assert!(enabled_by_siblings(&tags, with("a")));
        assert!(enabled_by_siblings(&tags, with("b")));
        assert!(!enabled_by_siblings(&tags, with("c")));
        assert!(
            !enabled_by_siblings(&tags, with("a|b")),
            "the bar is syntax, not part of a value"
        );
    }

    #[test]
    fn an_engine_crates_registration_does_not_make_its_owner_a_plugin_page() {
        record_origin("origin_test_engine_owner", pulsar_plugins::engine_origin!());
        record_origin("origin_test_plugin_owner", "some_plugin");
        assert_eq!(owner_origin("origin_test_engine_owner"), None);
        assert_eq!(
            owner_origin("origin_test_plugin_owner"),
            Some("some_plugin")
        );
    }
}
