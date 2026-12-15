//! This machine's editor device (`editor.renderer`): the GPU the editor is
//! created with, before any project is open.
//!
//! The settings themselves are described once, in
//! [`crate::renderer_device`]; a build's device is the same description
//! mounted as [`crate::project::renderer_device`]. Which of the two a host
//! reads, and when, is in that module's docs.

use pulsar_config::ConfigManager;

pub use crate::renderer_device::{
    BACKEND_PREFERENCE, GPU_PREFERENCE, HARDWARE_RAY_QUERIES, HARDWARE_RAY_QUERIES_DEFAULT,
    MAX_FRAME_LATENCY, STATIC_BLAS_BUILD, STATIC_BLAS_BUILD_DEFAULT,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "renderer";

pub fn register(cfg: &'static ConfigManager) {
    crate::renderer_device::register(
        cfg,
        NS,
        OWNER,
        "Renderer Device",
        "GPU device and surface options of this machine's editor; changes require restarting the \
         editor",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ray tracing is the default tier: a fresh install asks for ray queries.
    #[test]
    fn the_editor_device_asks_for_ray_queries_until_told_otherwise() {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(cfg);
        let ray_queries = cfg.get(NS, OWNER, HARDWARE_RAY_QUERIES).ok();
        assert_eq!(
            ray_queries.and_then(|value| value.as_bool().ok()),
            Some(HARDWARE_RAY_QUERIES_DEFAULT)
        );
    }
}
