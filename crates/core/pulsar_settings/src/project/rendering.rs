//! The renderer's settings, from Helio's own description of them
//! (`helio_settings::GROUPS`) and the groups plugins register for the
//! features they add ([`SettingsGroupRegistration`]): every setting appears
//! here with its label, page, range and default, under the group's owner
//! (`rendering`, a plugin's key). The engine reads them back through the
//! same description (`engine_backend`'s `project_settings`).
//!
//! A setting can follow a choice (`helio_settings::Follows`): what is in effect
//! is then the choice's value, not the stored one, so read one with
//! [`in_effect`] and write one with [`set`], which turns the choice to Custom.

use helio_settings::{Applies, HostValues, Kind, Place, Setting, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

use pulsar_config::{
    Color, ConfigManager, ConfigValue, DropdownOption, FieldType, NamespaceSchema, SchemaEntry,
    Validator,
};

pub const NS: &str = "project";

/// What to say where one of these settings is set and does nothing.
pub use super::no_effect_note;

/// A settings group a plugin adds to the project's rendering settings (the
/// settings of a feature it adds to the renderer), described as Helio
/// describes its own.
pub struct SettingsGroupRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub group: &'static helio_settings::Group,
}

impl pulsar_plugins::Contribution for SettingsGroupRegistration {
    const CATEGORY: &'static str = "settings.group";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.group.key.to_string()
    }

    fn label(&self) -> String {
        self.group.title.to_string()
    }
}

pulsar_plugins::registration!(SettingsGroupRegistration);

/// A project settings owner, besides the settings groups, that a plugin's
/// renderer config is built from (`RenderFeatureRegistration::configure`): a
/// change of it rebuilds the render graph.
pub struct RendererOwnerRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// The `project` owner.
    pub owner: &'static str,
}

impl pulsar_plugins::Contribution for RendererOwnerRegistration {
    const CATEGORY: &'static str = "settings.renderer_owner";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.owner.to_string()
    }
}

pulsar_plugins::registration!(RendererOwnerRegistration);

/// The owners every enabled plugin's [`RendererOwnerRegistration`] names.
pub fn renderer_owners() -> Vec<&'static str> {
    pulsar_plugins::registered::<RendererOwnerRegistration>()
        .map(|registration| registration.owner)
        .collect()
}

/// Every rendering settings group: Helio's, then the plugins'.
pub fn groups() -> Vec<&'static helio_settings::Group> {
    helio_settings::GROUPS
        .iter()
        .copied()
        .chain(
            pulsar_plugins::registered::<SettingsGroupRegistration>()
                .map(|registration| registration.group),
        )
        .collect()
}
/// Every setting a game's options menu may choose, as `group.key`: the groups'
/// but their colours, and the bloom settings of [`super::graphics`].
pub fn player_setting_names() -> Vec<String> {
    let bloom = super::graphics::PLAYER_KEYS.map(|key| format!("{}.{key}", super::graphics::OWNER));
    groups()
        .into_iter()
        .flat_map(|group| {
            group
                .settings
                .iter()
                .filter(|setting| !matches!(setting.kind, Kind::Color))
                .map(move |setting| format!("{}.{}", group.key, setting.key))
        })
        .chain(bloom)
        .collect()
}

/// The renderer's owner (`helio_settings::RENDERER`).
pub const OWNER: &str = "rendering";

/// The config value of a Helio setting's value.
pub fn config_value(value: &Value) -> ConfigValue {
    match value {
        Value::Bool(b) => ConfigValue::Bool(*b),
        Value::Number(n) => ConfigValue::Float(*n),
        Value::Text(t) => ConfigValue::String(t.to_string()),
        Value::Color(c) => {
            let [r, g, b] = [c[0], c[1], c[2]].map(|x| (linear_to_srgb(x) * 255.0).round() as u8);
            ConfigValue::Color(Color {
                r,
                g,
                b,
                a: (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
            })
        }
    }
}

/// The Helio value of a stored config value (`None`: a type it cannot be).
pub fn helio_value(value: ConfigValue) -> Option<Value> {
    Some(match value {
        ConfigValue::Bool(b) => Value::Bool(b),
        ConfigValue::Int(i) => Value::Number(i as f64),
        ConfigValue::Float(f) => Value::Number(f),
        ConfigValue::String(s) => Value::Text(s.into()),
        ConfigValue::Color(c) => Value::Color([
            srgb_to_linear(f32::from(c.r) / 255.0),
            srgb_to_linear(f32::from(c.g) / 255.0),
            srgb_to_linear(f32::from(c.b) / 255.0),
            f32::from(c.a) / 255.0,
        ]),
        ConfigValue::Array(_) => return None,
    })
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// What `cfg` stores for `group.key` (its default where nothing is).
fn stored(cfg: &ConfigManager, group: &str, key: &str) -> Option<Value> {
    cfg.get(NS, group, key).ok().and_then(helio_value)
}

/// Reads the registered groups' values in effect in `cfg`.
fn with_values<R>(cfg: &ConfigManager, read: impl FnOnce(&HostValues<'_>) -> R) -> R {
    let groups = groups();
    read(&HostValues {
        groups: &groups,
        stored: &|group, key| stored(cfg, group, key),
    })
}

/// `group`'s values in effect in `cfg`: the stored ones, and those the choices
/// they follow give.
pub fn resolve(
    cfg: &ConfigManager,
    group: &'static helio_settings::Group,
) -> helio_settings::Resolved {
    with_values(cfg, |values| values.resolve(group))
}

/// The value of `owner.key` in effect in `cfg` (`None`: no registered group
/// describes it).
pub fn in_effect(cfg: &ConfigManager, owner: &str, key: &str) -> Option<ConfigValue> {
    with_values(cfg, |values| {
        let place = values.find(owner, key)?;
        Some(config_value(&values.value(place)))
    })
}

/// The label of the choice that gives `owner.key` its value now, and of the
/// option chosen (`None`: it has its own value).
pub fn given_by(
    cfg: &ConfigManager,
    owner: &str,
    key: &str,
) -> Option<(&'static str, &'static str)> {
    with_values(cfg, |values| {
        let (_, setting) = values.find(owner, key)?;
        values.given(setting)?;
        let driver = values.driver(setting)?;
        let chosen = values.value(driver);
        let Kind::Choice(options) = driver.1.kind else {
            return None;
        };
        let option = options.iter().find(|o| chosen.text() == Some(o.value))?;
        Some((driver.1.label, option.label))
    })
}

/// Whether other settings take their value from `owner.key`.
pub fn is_driver(owner: &str, key: &str) -> bool {
    let groups = groups();
    let values = HostValues {
        groups: &groups,
        stored: &|_, _| None,
    };
    values
        .find(owner, key)
        .is_some_and(|place| !values.followers(place).is_empty())
}

/// Stores a value of `owner.key` that takes effect: a choice it follows turns
/// to Custom, with everything else that followed it kept as it is now. An owner
/// no group describes is written as it is.
pub fn set(
    cfg: &ConfigManager,
    owner: &str,
    key: &str,
    value: ConfigValue,
) -> Result<(), pulsar_config::ConfigError> {
    let handle = |owner: &str| {
        cfg.owner_handle(NS, owner)
            .ok_or_else(|| pulsar_config::ConfigError::OwnerNotFound {
                namespace: NS.to_owned(),
                owner: owner.split('/').map(str::to_owned).collect(),
            })
    };
    let target = handle(owner)?;
    // Refused before anything else is written.
    target.validate(key, &value)?;
    let first = with_values(cfg, |values| {
        values
            .find(owner, key)
            .map(|(_, setting)| values.customise(setting))
            .unwrap_or_default()
    });
    for (group, setting, value) in first {
        handle(group.key)?.set(setting.key, config_value(&value))?;
    }
    target.set(key, value)
}

/// The stored values a [`set`] of some settings can change, to put back when a
/// change was only for a while (a preview).
#[derive(Clone, Debug, PartialEq)]
pub struct Held(Vec<(&'static str, &'static str, Value)>);

impl Held {
    /// Those of `owner`'s `keys`.
    pub fn of(cfg: &ConfigManager, owner: &str, keys: &[&str]) -> Self {
        with_values(cfg, |values| {
            let mut places: Vec<Place> = keys
                .iter()
                .filter_map(|key| values.find(owner, key))
                .collect();
            let mut next = 0;
            while let Some(place) = places.get(next).copied() {
                next += 1;
                let Some(driver) = values.driver(place.1) else {
                    continue;
                };
                for touched in std::iter::once(driver).chain(values.followers(driver)) {
                    if !places
                        .iter()
                        .any(|p| p.0.key == touched.0.key && p.1.key == touched.1.key)
                    {
                        places.push(touched);
                    }
                }
            }
            Self(
                places
                    .into_iter()
                    .map(|(group, setting)| {
                        let value = (values.stored)(group.key, setting.key);
                        (
                            group.key,
                            setting.key,
                            value.unwrap_or_else(|| setting.default.clone()),
                        )
                    })
                    .collect(),
            )
        })
    }

    pub fn restore(&self, cfg: &ConfigManager) {
        for (owner, key, value) in &self.0 {
            if let Some(handle) = cfg.owner_handle(NS, owner) {
                if let Err(error) = handle.set(key, config_value(value)) {
                    tracing::warn!("{owner}.{key} was not put back: {error}");
                }
            }
        }
    }

    /// The held owners and keys whose stored value in `cfg` is no longer the
    /// held one.
    pub fn moved<'a>(
        &'a self,
        cfg: &'a ConfigManager,
    ) -> impl Iterator<Item = (&'static str, &'static str)> + 'a {
        self.0
            .iter()
            .filter(|(owner, key, value)| stored(cfg, owner, key).is_some_and(|now| now != *value))
            .map(|(owner, key, _)| (*owner, *key))
    }

    /// The held owners and keys.
    pub fn places(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        self.0.iter().map(|(owner, key, _)| (*owner, *key))
    }
}

/// Whether a registered group describes `owner`.
pub fn is_group(owner: &str) -> bool {
    groups().iter().any(|group| group.key == owner)
}

/// What a project's files hold for the groups (`(owner, key)` to value) as the
/// groups describe it now (`helio_settings::upgrade`: replaced keys, values out
/// of range), saying in the log what changed: once a load. Keys no group
/// describes are left out.
pub fn upgrade(
    files: impl IntoIterator<Item = ((String, String), ConfigValue)>,
) -> Vec<((String, String), ConfigValue)> {
    use helio_settings::Upgrade;
    let groups = groups();
    let mut stored: helio_settings::Stored = files
        .into_iter()
        .filter_map(|(place, value)| Some((place, helio_value(value)?)))
        .collect();
    for change in helio_settings::upgrade(&groups, &mut stored) {
        match change {
            Upgrade::Converted(what) => tracing::info!("project settings: {what}"),
            Upgrade::Corrected(what) => tracing::warn!("project settings: {what}"),
        }
    }
    stored
        .into_iter()
        .filter(|((owner, key), _)| {
            groups
                .iter()
                .any(|g| g.key == owner && g.setting(key).is_some())
        })
        .map(|(place, value)| (place, config_value(&value)))
        .collect()
}

/// The key that `owner.key` replaced, which a save of it removes.
pub fn replaced_key(owner: &str, key: &str) -> Option<&'static str> {
    groups()
        .into_iter()
        .find(|group| group.key == owner)
        .and_then(|group| group.setting(key))
        .and_then(|setting| setting.was.map(|was| was.key))
}

/// The keys `owner`'s settings replaced: a save removes them.
pub fn replaced_keys(owner: &str) -> Vec<&'static str> {
    groups()
        .into_iter()
        .filter(|group| group.key == owner)
        .flat_map(|group| {
            group
                .settings
                .iter()
                .filter_map(|s| s.was.map(|was| was.key))
        })
        .collect()
}

/// The choices a save writes although they are at their default
/// (`helio_settings::pinned`), given which settings are not.
pub fn pinned(changed: impl Fn(&str, &str) -> bool) -> Vec<(&'static str, &'static str)> {
    helio_settings::pinned(&groups(), changed)
}

/// Said in the description of every setting whose change rebuilds the renderer.
pub const TAKES_A_MOMENT: &str = "Takes some seconds to apply";

/// The renderers rebuilding now ([`Rebuilding`]).
static REBUILDING: AtomicUsize = AtomicUsize::new(0);

/// One renderer's part in [`rebuilding`]: it says each frame whether a change
/// it was given still waits for its rebuild.
#[derive(Debug, Default)]
pub struct Rebuilding(bool);

impl Rebuilding {
    pub fn set(&mut self, on: bool) {
        if on != self.0 {
            self.0 = on;
            if on {
                REBUILDING.fetch_add(1, Ordering::AcqRel);
            } else {
                REBUILDING.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
}

impl Drop for Rebuilding {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Whether some renderer is still rebuilding itself for a changed setting: what
/// it shows is made with the settings before.
pub fn rebuilding() -> bool {
    REBUILDING.load(Ordering::Acquire) > 0
}

/// The schema entry of `place`'s setting.
fn entry(values: &HostValues<'_>, place: Place) -> SchemaEntry {
    let setting: &Setting = place.1;
    let mut description = setting.description.to_string();
    if values.takes_a_moment(place) {
        description = format!("{}. {TAKES_A_MOMENT}", description.trim_end_matches('.'));
    }
    let mut entry = SchemaEntry::new(description, config_value(&setting.default))
        .label(setting.label)
        .page(setting.page)
        .tag(super::TAG_TOOL_WRITABLE);
    if setting.advanced {
        entry = entry.tag(super::TAG_ADVANCED);
    }
    if let Some(unit) = setting.unit {
        entry = entry.tag(format!("{}{}", super::UNIT_PREFIX, unit.label()));
    }
    if let Some((key, wanted)) = setting.enabled_when {
        entry = entry.tag(format!("{}{key}={wanted}", super::ENABLED_WHEN_PREFIX));
    }
    if values.takes_a_moment(place) {
        entry = entry.tag(super::TAG_TAKES_A_MOMENT);
    }
    if setting.applies == Applies::Restart {
        entry = entry.requires_restart();
    }
    match setting.kind {
        Kind::Toggle => entry.field_type(FieldType::Checkbox),
        Kind::Number { min, max, step } => entry
            .field_type(FieldType::Slider { min, max, step })
            .validator(Validator::float_range(min, max)),
        Kind::Integer { min, max } => entry.field_type(FieldType::NumberInput {
            min: Some(min as f64),
            max: Some(max as f64),
            step: Some(1.0),
        }),
        Kind::Choice(options) => entry.field_type(FieldType::Dropdown {
            options: options
                .iter()
                .map(|o| DropdownOption::new(o.label, o.value))
                .collect(),
        }),
        Kind::Color => entry.field_type(FieldType::ColorPicker),
    }
}

pub fn register(cfg: &'static ConfigManager) {
    let plugin_groups = pulsar_plugins::registered::<SettingsGroupRegistration>()
        .map(|registration| (registration.group, Some(registration.origin)));
    let engine_groups = helio_settings::GROUPS.iter().map(|group| (*group, None));
    let all = groups();
    let values = HostValues {
        groups: &all,
        stored: &|_, _| None,
    };
    for (group, origin) in engine_groups.chain(plugin_groups) {
        let schema = group.settings.iter().fold(
            NamespaceSchema::new(group.title, group.description),
            |schema, setting| schema.setting(setting.key, entry(&values, (group, setting))),
        );
        if cfg.register(NS, group.key, schema).is_ok() {
            if let Some(origin) = origin {
                super::record_origin(group.key, origin);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_round_trips_through_the_config() {
        for group in groups() {
            for setting in group.settings {
                let back =
                    helio_value(config_value(&setting.default)).and_then(|v| setting.accept(v));
                assert_eq!(
                    back.as_ref(),
                    Some(&setting.default),
                    "{}.{}",
                    group.key,
                    setting.key
                );
            }
        }
    }

    /// A choice in one group and a setting in it that follows, over a database of its own.
    #[test]
    fn a_disabled_scale_says_which_choice_it_waits_for() {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(cfg);
        let settings = cfg.list_settings(NS, OWNER).expect("registered");
        let scale = settings
            .iter()
            .find(|s| s.key == "render_scale")
            .expect("a setting");
        assert!(scale.tags.contains(&format!(
            "{}tsr_quality=off",
            super::super::ENABLED_WHEN_PREFIX
        )));
        // The scale changes in the next frame; its choice rebuilds the renderer, and says so.
        let says_a_moment = |s: &pulsar_config::SettingInfo| {
            let tagged = s.tags.iter().any(|t| t == super::super::TAG_TAKES_A_MOMENT);
            assert_eq!(tagged, s.description.ends_with(TAKES_A_MOMENT), "{}", s.key);
            tagged
        };
        assert!(!says_a_moment(scale));
        assert!(says_a_moment(
            settings
                .iter()
                .find(|s| s.key == "tsr_quality")
                .expect("a setting")
        ));
        let sharpness = settings
            .iter()
            .find(|s| s.key == "upscale_filter_width")
            .expect("a setting");
        assert!(sharpness
            .tags
            .iter()
            .any(|t| t == super::super::TAG_ADVANCED));
        assert!(!says_a_moment(sharpness));
        // Under a fixed upscaling preset the scale is stored and does nothing, and says so.
        let note = || super::super::no_effect_note(cfg, NS, OWNER, "render_scale");
        let quality = |to: &str| {
            set(cfg, OWNER, "tsr_quality", ConfigValue::String(to.into())).expect("an option");
        };
        quality("native");
        let said = note().expect("no effect under a preset");
        assert!(said.starts_with("No effect while "), "{said}");
        assert!(!said.contains("tsr_quality"), "labels, not keys: {said}");
        quality("off");
        assert_eq!(note(), None);
        // A setting that follows nothing is written as it is, and one out of range is refused.
        set(cfg, OWNER, "render_scale", ConfigValue::Float(0.5)).expect("in range");
        assert_eq!(
            in_effect(cfg, OWNER, "render_scale"),
            Some(ConfigValue::Float(0.5))
        );
        assert!(set(cfg, OWNER, "render_scale", ConfigValue::Float(9.0)).is_err());
        assert_eq!(given_by(cfg, OWNER, "render_scale"), None);
    }

    #[test]
    fn rebuilding_is_said_while_any_renderer_is_and_ends_with_it() {
        let mut one = Rebuilding::default();
        let mut two = Rebuilding::default();
        one.set(true);
        one.set(true);
        two.set(true);
        one.set(false);
        assert!(rebuilding());
        drop(two);
        assert!(!rebuilding());
    }
}
