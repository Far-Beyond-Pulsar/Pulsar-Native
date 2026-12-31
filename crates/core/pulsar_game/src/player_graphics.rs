//! A player's graphics options: what a game's options menu chose, over the
//! project's settings, and the file that keeps it between runs.
//!
//! Window choices (window, vsync, HDR, frame rate caps) are part of
//! [`GameControl`]'s own state; this module adds the renderer's settings and
//! saves both. A standalone host calls [`GameControl::load_graphics`] before
//! the game starts. Without that call (Play-in-Editor, a server, a movie
//! render) settings are remembered for the run, so a menu shows what was
//! picked, and nothing is applied or written: the settings there are the
//! project's own.
//!
//! A setting is named `group.key` (`rendering.tsr_quality`): the groups of
//! `pulsar_settings::project::rendering::groups`, which the enabled plugins
//! add to, and the two bloom settings of `graphics`.

use std::path::PathBuf;

use engine_state::settings::ConfigManager;
use helio_settings::Kind;
use pulsar_settings::project::{graphics, rendering};
use serde::{Deserialize, Serialize};

use crate::game_control::{GameControl, WindowMode, WindowRequest};

/// The file in the player's data folder (the project's `.pulsar` while it is
/// not packaged).
pub const FILE: &str = "player_graphics.json";

/// The value of a graphics setting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    Toggle(bool),
    Number(f64),
    Choice(String),
}

/// What the file holds.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    window: Option<SavedWindow>,
    vsync: Option<bool>,
    hdr: Option<bool>,
    frame_rate_cap: Option<u32>,
    unfocused_frame_rate_cap: Option<u32>,
    /// In the order they were chosen: choosing one setting can change what
    /// another follows, so they are applied again in that order.
    settings: Vec<(String, SettingValue)>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SavedWindow {
    mode: String,
    size: [u32; 2],
    display: String,
}

/// What puts a setting back to what it was before the player chose.
enum Before {
    Rendering(rendering::Held),
    Bloom(&'static str, engine_state::settings::ConfigValue),
}

/// The part of [`GameControl`]'s state this module owns.
#[derive(Default)]
pub(crate) struct PlayerGraphics {
    settings: Vec<(String, SettingValue)>,
    before: Vec<Before>,
    /// Set by [`GameControl::load_graphics`]: this is a standalone game.
    file: Option<PathBuf>,
}

/// A registered setting.
struct Found {
    group: &'static str,
    key: &'static str,
    kind: Kind,
}

fn find(name: &str) -> Option<Found> {
    let (group, key) = name.trim().rsplit_once('.')?;
    if group == graphics::OWNER {
        let key = graphics::PLAYER_KEYS
            .into_iter()
            .find(|bloom| *bloom == key)?;
        let kind = if key == "bloom_enabled" {
            Kind::Toggle
        } else {
            Kind::Number {
                min: 0.0,
                max: 5.0,
                step: 0.1,
            }
        };
        return Some(Found {
            group: graphics::OWNER,
            key,
            kind,
        });
    }
    let group = rendering::groups().into_iter().find(|g| g.key == group)?;
    let setting = group.setting(key)?;
    (!matches!(setting.kind, Kind::Color)).then_some(Found {
        group: group.key,
        key: setting.key,
        kind: setting.kind,
    })
}

/// The values a choice setting offers; empty for any other.
pub fn setting_choices(name: &str) -> Vec<String> {
    match find(name).map(|found| found.kind) {
        Some(Kind::Choice(options)) => options.iter().map(|o| o.value.to_owned()).collect(),
        _ => Vec::new(),
    }
}

/// `value` as `found` holds it: a number in its range, a choice it offers.
fn accept(found: &Found, value: &SettingValue) -> Result<SettingValue, String> {
    let name = format!("{}.{}", found.group, found.key);
    match (found.kind, value) {
        (Kind::Toggle, SettingValue::Toggle(on)) => Ok(SettingValue::Toggle(*on)),
        (Kind::Number { min, max, .. }, SettingValue::Number(n)) if n.is_finite() => {
            Ok(SettingValue::Number(n.clamp(min, max)))
        }
        (Kind::Integer { min, max }, SettingValue::Number(n)) if n.is_finite() => Ok(
            SettingValue::Number(n.round().clamp(min as f64, max as f64)),
        ),
        (Kind::Choice(options), SettingValue::Choice(text)) => options
            .iter()
            .find(|option| option.value.eq_ignore_ascii_case(text.trim()))
            .map(|option| SettingValue::Choice(option.value.to_owned()))
            .ok_or_else(|| {
                let offered: Vec<&str> = options.iter().map(|o| o.value).collect();
                format!("`{name}` offers {}, not `{text}`", offered.join(", "))
            }),
        _ => Err(format!("`{name}` does not take {value:?}")),
    }
}

/// Numbers, whole ones too, are stored as floats, as the settings register them.
fn config_value(value: &SettingValue) -> engine_state::settings::ConfigValue {
    use engine_state::settings::ConfigValue;
    match value {
        SettingValue::Toggle(on) => ConfigValue::Bool(*on),
        SettingValue::Number(n) => ConfigValue::Float(*n),
        SettingValue::Choice(text) => ConfigValue::String(text.clone()),
    }
}

fn setting_value(value: engine_state::settings::ConfigValue) -> Option<SettingValue> {
    use engine_state::settings::ConfigValue;
    Some(match value {
        ConfigValue::Bool(on) => SettingValue::Toggle(on),
        ConfigValue::Int(n) => SettingValue::Number(n as f64),
        ConfigValue::Float(n) => SettingValue::Number(n),
        ConfigValue::String(text) => SettingValue::Choice(text),
        _ => return None,
    })
}

/// Make `config` hold `value`, keeping what was there in `state`.
fn apply(
    state: &mut PlayerGraphics,
    config: &ConfigManager,
    found: &Found,
    value: &SettingValue,
) -> Result<(), String> {
    let before = if found.group == graphics::OWNER {
        config
            .get(graphics::NS, found.group, found.key)
            .ok()
            .map(|value| Before::Bloom(found.key, value))
    } else {
        Some(Before::Rendering(rendering::Held::of(
            config,
            found.group,
            &[found.key],
        )))
    };
    rendering::set(config, found.group, found.key, config_value(value))
        .map_err(|error| format!("{}.{}: {error}", found.group, found.key))?;
    // Only the value from before the first choice: a slider chooses every
    // frame, and a reset goes back to where it began.
    let name = format!("{}.{}", found.group, found.key);
    if !state.settings.iter().any(|(chosen, _)| *chosen == name) {
        state.before.extend(before);
    }
    Ok(())
}

impl GameControl {
    /// Choose the renderer setting `name` (`group.key`). A number outside
    /// its range is taken to the nearest end. It takes effect at once; a
    /// setting of the renderer's graph rebuilds it first, while the old one
    /// draws. [`Self::save_graphics`] keeps it for the next run.
    pub fn set_graphics_setting(&self, name: &str, value: SettingValue) -> Result<(), String> {
        self.set_graphics_setting_in(engine_state::settings::global_config(), name, value)
    }

    fn set_graphics_setting_in(
        &self,
        config: &ConfigManager,
        name: &str,
        value: SettingValue,
    ) -> Result<(), String> {
        let found = find(name).ok_or_else(|| format!("`{name}` is not a graphics setting"))?;
        let value = accept(&found, &value)?;
        let mut state = self.player_graphics();
        if state.file.is_some() {
            apply(&mut state, config, &found, &value)?;
        }
        let name = format!("{}.{}", found.group, found.key);
        state.settings.retain(|(chosen, _)| *chosen != name);
        state.settings.push((name, value));
        Ok(())
    }

    /// The value of `name` in effect, or in a run that applies nothing the one
    /// chosen; `None` for a name that is not a graphics setting.
    pub fn graphics_setting(&self, name: &str) -> Option<SettingValue> {
        self.graphics_setting_in(engine_state::settings::global_config(), name)
    }

    fn graphics_setting_in(&self, config: &ConfigManager, name: &str) -> Option<SettingValue> {
        let found = find(name)?;
        let state = self.player_graphics();
        if state.file.is_none() {
            let name = format!("{}.{}", found.group, found.key);
            if let Some((_, value)) = state.settings.iter().find(|(chosen, _)| *chosen == name) {
                return Some(value.clone());
            }
        }
        let value = if found.group == graphics::OWNER {
            config.get(graphics::NS, found.group, found.key).ok()
        } else {
            rendering::in_effect(config, found.group, found.key)
        };
        value.and_then(setting_value)
    }

    /// Keep the player's graphics choices for the next run. Does nothing but
    /// say so where the game has no file for them.
    pub fn save_graphics(&self) -> Result<(), String> {
        let state = self.player_graphics();
        let Some(file) = &state.file else {
            tracing::info!("Graphics options are only saved by a standalone game");
            return Ok(());
        };
        let saved = Saved {
            window: self.chosen_window().map(|request| SavedWindow {
                mode: request.mode.name().to_owned(),
                size: request.size,
                display: request.display,
            }),
            vsync: self.vsync(),
            hdr: self.hdr(),
            frame_rate_cap: self.frame_rate_cap(),
            unfocused_frame_rate_cap: Some(self.unfocused_frame_rate_cap()),
            settings: state.settings.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&saved).map_err(|error| error.to_string())?;
        if let Some(folder) = file.parent() {
            engine_fs::virtual_fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        engine_fs::virtual_fs::write_file_atomically(file, &bytes)
            .map_err(|error| format!("{}: {error}", file.display()))
    }

    /// Put the settings back to the project's and forget the saved choices.
    /// The window, vsync and HDR are the project's again from the next start.
    pub fn reset_graphics(&self) -> Result<(), String> {
        self.reset_graphics_in(engine_state::settings::global_config())
    }

    fn reset_graphics_in(&self, config: &ConfigManager) -> Result<(), String> {
        self.forget_window_choices();
        let mut state = self.player_graphics();
        state.settings.clear();
        // Newest first, so that the oldest value of each setting is written last.
        while let Some(before) = state.before.pop() {
            match before {
                Before::Rendering(held) => held.restore(config),
                Before::Bloom(key, value) => {
                    rendering::set(config, graphics::OWNER, key, value)
                        .map_err(|error| error.to_string())?;
                }
            }
        }
        match &state.file {
            Some(file) if engine_fs::virtual_fs::is_file(file) => {
                engine_fs::virtual_fs::delete_path(file)
                    .map_err(|error| format!("{}: {error}", file.display()))
            }
            _ => Ok(()),
        }
    }

    /// Say that this is a standalone game which keeps the player's choices in
    /// `file`, and apply what it holds. Call it after the project's settings
    /// are loaded and before the game starts.
    pub fn load_graphics(&self, file: PathBuf) {
        self.load_graphics_in(engine_state::settings::global_config(), file);
    }

    fn load_graphics_in(&self, config: &ConfigManager, file: PathBuf) {
        let saved = engine_fs::virtual_fs::is_file(&file)
            .then(|| {
                engine_fs::virtual_fs::read_file(&file)
                    .map_err(|error| error.to_string())
                    .and_then(|bytes| {
                        serde_json::from_slice::<Saved>(&bytes).map_err(|error| error.to_string())
                    })
                    .map_err(|error| {
                        tracing::warn!(
                            file = %file.display(),
                            "The saved graphics options were not read: {error}"
                        );
                    })
                    .ok()
            })
            .flatten()
            .unwrap_or_default();
        self.player_graphics().file = Some(file);
        for (name, value) in saved.settings {
            // A plugin's setting can be gone since it was saved.
            if let Err(error) = self.set_graphics_setting_in(config, &name, value) {
                tracing::warn!("A saved graphics option was left out: {error}");
            }
        }
        if let Some(window) = saved.window {
            if let Some(mode) = WindowMode::parse(&window.mode) {
                self.set_window(WindowRequest {
                    mode,
                    size: window.size,
                    display: window.display,
                });
            }
        }
        if let Some(on) = saved.vsync {
            self.set_vsync(on);
        }
        if let Some(on) = saved.hdr {
            self.set_hdr(on);
        }
        if let Some(fps) = saved.frame_rate_cap {
            self.set_frame_rate_cap(fps);
        }
        if let Some(fps) = saved.unfocused_frame_rate_cap {
            self.set_unfocused_frame_rate_cap(fps);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> &'static ConfigManager {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        rendering::register(config);
        graphics::register(config);
        config
    }

    fn choice(text: &str) -> SettingValue {
        SettingValue::Choice(text.to_owned())
    }

    const UPSCALING: &str = "rendering.tsr_quality";
    const SCALE: &str = "rendering.render_scale";

    #[test]
    fn a_run_without_a_file_remembers_choices_and_applies_none() {
        let (config, control) = (config(), GameControl::default());
        control
            .set_graphics_setting_in(config, UPSCALING, choice("performance"))
            .unwrap();
        assert_eq!(
            control.graphics_setting_in(config, UPSCALING),
            Some(choice("performance"))
        );
        assert_eq!(
            GameControl::default().graphics_setting_in(config, UPSCALING),
            Some(choice("auto"))
        );
        control.save_graphics().unwrap();
    }

    #[test]
    fn a_value_must_fit_its_setting() {
        let (config, control) = (config(), GameControl::default());
        let set = |name, value| control.set_graphics_setting_in(config, name, value);
        assert!(set("rendering.nothing", SettingValue::Toggle(true)).is_err());
        assert!(set("rendering.background_color", choice("red")).is_err());
        assert!(set(UPSCALING, choice("fastest")).is_err());
        assert!(set(SCALE, SettingValue::Toggle(true)).is_err());
        set(SCALE, SettingValue::Number(9.0)).unwrap();
        assert_eq!(
            control.graphics_setting_in(config, SCALE),
            Some(SettingValue::Number(1.0))
        );
        set(UPSCALING, choice("Quality")).unwrap();
        assert_eq!(
            control.graphics_setting_in(config, UPSCALING),
            Some(choice("quality"))
        );
    }

    #[test]
    fn saved_choices_come_back_and_reset_gives_the_projects_again() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE);
        let (config_a, control) = (config(), GameControl::default());
        control.load_graphics_in(config_a, file.clone());
        for (name, value) in [
            (UPSCALING, choice("off")),
            (SCALE, SettingValue::Number(0.5)),
            ("graphics.bloom_enabled", SettingValue::Toggle(false)),
        ] {
            control
                .set_graphics_setting_in(config_a, name, value)
                .unwrap();
        }
        control.set_vsync(false);
        control.set_hdr(true);
        control.set_window(WindowRequest {
            mode: WindowMode::Borderless,
            display: "A".to_owned(),
            size: [1920, 1080],
        });
        control.save_graphics().unwrap();

        let (config_b, next) = (config(), GameControl::default());
        next.load_graphics_in(config_b, file.clone());
        assert_eq!(
            next.graphics_setting_in(config_b, SCALE),
            Some(SettingValue::Number(0.5))
        );
        assert_eq!(
            next.graphics_setting_in(config_b, "graphics.bloom_enabled"),
            Some(SettingValue::Toggle(false))
        );
        assert_eq!(next.vsync(), Some(false));
        assert_eq!(next.hdr(), Some(true));
        assert_eq!(next.chosen_window(), control.chosen_window());

        next.reset_graphics_in(config_b).unwrap();
        assert_eq!(
            next.graphics_setting_in(config_b, UPSCALING),
            Some(choice("auto"))
        );
        assert_eq!(
            next.graphics_setting_in(config_b, "graphics.bloom_enabled"),
            Some(SettingValue::Toggle(true))
        );
        assert!(!engine_fs::virtual_fs::is_file(&file));
    }

    #[test]
    fn every_listed_setting_can_be_read() {
        let (config, control) = (config(), GameControl::default());
        let names = rendering::player_setting_names();
        assert!(names.iter().any(|name| name == UPSCALING));
        for name in names {
            assert!(
                control.graphics_setting_in(config, &name).is_some(),
                "{name}"
            );
        }
        assert!(setting_choices(UPSCALING).contains(&"off".to_owned()));
    }
}
