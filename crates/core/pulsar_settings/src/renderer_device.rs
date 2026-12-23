//! The GPU device settings, described once and mounted where each host needs
//! them.
//!
//! A host creates its graphics device from these: the graphics API, the
//! adapter it prefers, whether the device asks for hardware ray queries, how
//! static meshes build their ray-traced acceleration structures, how much video
//! memory it takes from the driver at a time, and how many frames may be queued
//! for presentation. They are mounted twice because they
//! are two different decisions:
//!
//! - [`editor::renderer`](crate::editor::renderer) (`editor.renderer`): this
//!   machine's editor. Its device is created at startup, before any project is
//!   open, so no project setting can reach it.
//! - [`project::renderer_device`](crate::project::renderer_device)
//!   (`project.renderer_device`): the device a build runs. It is a project
//!   setting, so the packer ships it and a game loads it
//!   (`pulsar_game::standalone::prepare_engine`): a game is created the way its
//!   project was tuned, not with the schema defaults.
//!
//! `engine_state::settings::DevicePolicy` reads either mount, and each host
//! hands the policy it means to `request_engine_device`.

use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

/// The graphics API a host asks for: `auto` (Vulkan wherever an adapter has
/// it), `vulkan`, `dx12`, `metal` or `gl`.
pub const BACKEND_PREFERENCE: &str = "backend_preference";
pub const BACKEND_PREFERENCE_DEFAULT: &str = "auto";

/// The adapter a host prefers: `high_performance` (a discrete GPU), `low_power`
/// or `auto` (the driver's choice).
pub const GPU_PREFERENCE: &str = "gpu_preference";
pub const GPU_PREFERENCE_DEFAULT: &str = "high_performance";

/// Whether the device asks for the GPU's hardware ray queries where the
/// adapter runs them.
pub const HARDWARE_RAY_QUERIES: &str = "hardware_ray_queries";
pub const HARDWARE_RAY_QUERIES_DEFAULT: bool = true;

/// How static meshes build their acceleration structures: `auto` (the
/// platform's choice), `fast_trace` or `fast_build`.
pub const STATIC_BLAS_BUILD: &str = "static_blas_build";
pub const STATIC_BLAS_BUILD_DEFAULT: &str = "auto";

/// How much video memory the device takes from the driver at a time, for the
/// resources that share a block: `small` (up to 64 MiB) or `large` (up to
/// 256 MiB).
pub const MEMORY_BLOCKS: &str = "memory_blocks";
pub const MEMORY_BLOCKS_DEFAULT: &str = "small";

/// Whether a Direct3D 12 device may make buffers past 2 GiB, up to just under
/// 4, where the card has them. Off: every buffer stays under 2 GiB, as on
/// every other card.
pub const LARGE_BUFFERS: &str = "large_buffers";
pub const LARGE_BUFFERS_DEFAULT: bool = false;

/// The most frames a host queues for presentation (1 to 4).
pub const MAX_FRAME_LATENCY: &str = "max_frame_latency";
pub const MAX_FRAME_LATENCY_DEFAULT: i64 = 1;

/// The settings of one device mount, under `title` and `description`: what the
/// window reads to say whose device they are ("this machine's editor" against
/// "the device a build runs").
pub fn schema(title: &'static str, description: &'static str) -> NamespaceSchema {
    NamespaceSchema::new(title, description)
        .setting(
            BACKEND_PREFERENCE,
            SchemaEntry::new("Graphics API backend (Automatic prefers Vulkan)", BACKEND_PREFERENCE_DEFAULT)
                .label("Graphics Backend")
                .page("Renderer / Device")
                .requires_restart()
                .field_type(FieldType::Dropdown {
                    options: vec![
                        DropdownOption::new("Automatic", "auto"),
                        DropdownOption::new("Vulkan", "vulkan"),
                        DropdownOption::new("DX12", "dx12"),
                        DropdownOption::new("Metal", "metal"),
                        DropdownOption::new("OpenGL", "gl"),
                    ],
                }),
        )
        .setting(
            GPU_PREFERENCE,
            SchemaEntry::new("GPU adapter selection policy", GPU_PREFERENCE_DEFAULT)
                .label("GPU Preference")
                .page("Renderer / Device")
                .requires_restart()
                .field_type(FieldType::Dropdown {
                    options: vec![
                        DropdownOption::new("High Performance", "high_performance"),
                        DropdownOption::new("Low Power", "low_power"),
                        DropdownOption::new("Automatic", "auto"),
                    ],
                }),
        )
        .setting(
            HARDWARE_RAY_QUERIES,
            SchemaEntry::new(
                "Trace rays with the GPU's hardware ray queries when it has them. Meshes are traced \
                 with them (global illumination, traced reflections and shadows); without, the \
                 renderer uses its tier that needs none",
                HARDWARE_RAY_QUERIES_DEFAULT,
            )
            .label("Hardware Ray Queries")
            .page("Renderer / Device")
            .requires_restart()
            .field_type(FieldType::Checkbox),
        )
        .setting(
            STATIC_BLAS_BUILD,
            SchemaEntry::new(
                "How ray-traced static meshes build their acceleration structures. Automatic uses \
                 Fast Build on macOS, where Apple's driver aborts building the Fast Trace \
                 structures on some GPUs and OS versions, and Fast Trace elsewhere",
                STATIC_BLAS_BUILD_DEFAULT,
            )
            .label("Static Mesh Ray Build")
            .page("Renderer / Device")
            .requires_restart()
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Automatic", "auto"),
                    DropdownOption::new("Fast Trace", "fast_trace"),
                    DropdownOption::new("Fast Build", "fast_build"),
                ],
            }),
        )
        .setting(
            MEMORY_BLOCKS,
            SchemaEntry::new(
                "How much video memory is taken from the driver at a time. Small blocks go back \
                 to it sooner after a level has loaded and leave less unused; large blocks ask \
                 the driver less often. A phone or a standalone headset always uses small ones",
                MEMORY_BLOCKS_DEFAULT,
            )
            .label("Video Memory Blocks")
            .page("Renderer / Device")
            .requires_restart()
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Small (64 MiB)", "small"),
                    DropdownOption::new("Large (256 MiB)", "large"),
                ],
            }),
        )
        .setting(
            LARGE_BUFFERS,
            SchemaEntry::new(
                "Let one buffer hold more than 2 GiB, up to just under 4, on a recent card under \
                 Direct3D 12. Very large levels keep more loaded detail with it. Not tried on many \
                 cards yet; other cards and other backends stay at their usual limit",
                LARGE_BUFFERS_DEFAULT,
            )
            .label("Large Buffers")
            .page("Renderer / Device")
            .requires_restart()
            .field_type(FieldType::Checkbox),
        )
        .setting(
            MAX_FRAME_LATENCY,
            SchemaEntry::new("Maximum frames queued for presentation", MAX_FRAME_LATENCY_DEFAULT)
                .label("Maximum Frame Latency")
                .page("Renderer / Device")
                .requires_restart()
                .field_type(FieldType::NumberInput {
                    min: Some(1.0),
                    max: Some(4.0),
                    step: Some(1.0),
                })
                .validator(Validator::int_range(1, 4)),
        )
}

/// Register the device settings of one mount (`ns`, `owner`) with `title` and
/// `description`.
pub fn register(
    cfg: &'static ConfigManager,
    ns: &'static str,
    owner: &'static str,
    title: &'static str,
    description: &'static str,
) {
    let _ = cfg.register(ns, owner, schema(title, description));
}

/// Every device setting's key, in the order the schema declares them.
pub const KEYS: [&str; 7] = [
    BACKEND_PREFERENCE,
    GPU_PREFERENCE,
    HARDWARE_RAY_QUERIES,
    STATIC_BLAS_BUILD,
    MEMORY_BLOCKS,
    LARGE_BUFFERS,
    MAX_FRAME_LATENCY,
];

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_config::ConfigManager;

    fn registered() -> &'static ConfigManager {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(cfg, "test_device", "renderer", "Renderer Device", "a test");
        cfg
    }

    /// Every setting is read when the GPU device is created, so each one has
    /// to tell the settings screen it applies after a restart.
    #[test]
    fn every_device_setting_requires_a_restart() {
        let cfg = registered();
        let settings = cfg
            .list_settings("test_device", "renderer")
            .expect("the device owner is registered");
        let keys: Vec<&str> = settings.iter().map(|s| s.key.as_str()).collect();
        for key in KEYS {
            assert!(keys.contains(&key), "{key} is missing from the schema");
        }
        for setting in &settings {
            assert!(
                setting.requires_restart(),
                "{} must require a restart",
                setting.key
            );
        }
    }

    /// The schema's defaults are the typed defaults the policy falls back to
    /// when no file was written, so a project that saved nothing runs what the
    /// code says.
    #[test]
    fn the_schema_defaults_are_the_typed_defaults() {
        use pulsar_config::ConfigValue;
        let cfg = registered();
        let default = |key: &str| -> ConfigValue {
            cfg.list_settings("test_device", "renderer")
                .expect("registered")
                .into_iter()
                .find(|info| info.key == key)
                .expect("key")
                .default_value
        };
        assert_eq!(
            default(BACKEND_PREFERENCE),
            ConfigValue::String(BACKEND_PREFERENCE_DEFAULT.to_owned())
        );
        assert_eq!(
            default(GPU_PREFERENCE),
            ConfigValue::String(GPU_PREFERENCE_DEFAULT.to_owned())
        );
        assert_eq!(
            default(HARDWARE_RAY_QUERIES),
            ConfigValue::Bool(HARDWARE_RAY_QUERIES_DEFAULT)
        );
        assert_eq!(
            default(STATIC_BLAS_BUILD),
            ConfigValue::String(STATIC_BLAS_BUILD_DEFAULT.to_owned())
        );
        assert_eq!(
            default(MEMORY_BLOCKS),
            ConfigValue::String(MEMORY_BLOCKS_DEFAULT.to_owned())
        );
        assert_eq!(
            default(LARGE_BUFFERS),
            ConfigValue::Bool(LARGE_BUFFERS_DEFAULT)
        );
        assert_eq!(
            default(MAX_FRAME_LATENCY),
            ConfigValue::Int(MAX_FRAME_LATENCY_DEFAULT)
        );
    }
}
