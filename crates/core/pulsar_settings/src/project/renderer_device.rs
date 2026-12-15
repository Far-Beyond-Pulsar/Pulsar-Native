//! The device a build runs (`project.renderer_device`).
//!
//! A game creates its graphics device from these settings, so they are a
//! `project` owner: the packer ships them with the content and a game loads
//! them before it makes its device (`pulsar_game::standalone::prepare_engine`).
//! The editor's own device is the same description mounted as
//! [`crate::editor::renderer`], because its device is created before a project
//! is open; [`crate::renderer_device`] explains the pair.

use pulsar_config::ConfigManager;

pub const NS: &str = "project";
pub const OWNER: &str = "renderer_device";

pub fn register(cfg: &'static ConfigManager) {
    crate::renderer_device::register(
        cfg,
        NS,
        OWNER,
        "Renderer Device",
        "The GPU device a built game creates (its graphics API, adapter, ray tracing tier and \
         frame latency). It ships with the content: a game runs the device its project was tuned \
         on; changes require restarting the game",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_device_is_a_project_owner_so_it_ships() {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(cfg);
        let owners = cfg.list_owners(NS);
        assert!(
            owners.iter().any(|owner| owner.join("/") == OWNER),
            "a game reads project owners, so the build's device must be one (it was {owners:?})"
        );
    }
}
