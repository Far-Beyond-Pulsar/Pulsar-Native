//! `streaming.load_budget_mb`: what the loads in flight may take together,
//! given to SceneDB when a project's scene first loads assets and again when the
//! setting changes.

use engine_state::settings::{global_config, ConfigManager, ConfigValue};
use pulsar_settings::project::{streaming, Watch};
use std::sync::OnceLock;

/// The setting in bytes; `None` (0, the default): SceneDB takes it from the
/// machine's memory.
fn bytes(config: &ConfigManager) -> Option<u64> {
    match config.get(streaming::NS, streaming::OWNER, "load_budget_mb") {
        Ok(ConfigValue::Int(mb)) if mb > 0 => Some((mb as u64) << 20),
        _ => None,
    }
}

/// Gives SceneDB the budget if the setting changed. An atomic load otherwise.
pub(super) fn follow() {
    static WATCH: OnceLock<Watch> = OnceLock::new();
    let watch = WATCH.get_or_init(|| Watch::new(global_config(), streaming::OWNER));
    if watch.is_changed() && watch.take() {
        pulsar_scenedb::set_load_budget(bytes(global_config()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_the_budget_and_zero_leaves_it_to_the_machine() {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        streaming::register(config);
        assert_eq!(bytes(config), None);
        let set = |mb| {
            config
                .owner_handle(streaming::NS, streaming::OWNER)
                .unwrap()
                .set("load_budget_mb", ConfigValue::Int(mb))
                .unwrap()
        };
        let watch = Watch::new(config, streaming::OWNER);
        watch.take();
        set(512);
        assert!(watch.take(), "a change is noticed while running");
        assert_eq!(bytes(config), Some(512 << 20));
        pulsar_scenedb::set_load_budget(bytes(config));
        assert_eq!(pulsar_scenedb::load_budget_use().limit, 512 << 20);
        set(0);
        pulsar_scenedb::set_load_budget(bytes(config));
        assert_ne!(pulsar_scenedb::load_budget_use().limit, 0);
    }
}
