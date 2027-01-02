use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

pub const NS: &str = "project";
pub const OWNER: &str = "graphics";

/// The settings here that a game's options menu may choose.
pub const PLAYER_KEYS: [&str; 2] = ["bloom_enabled", "bloom_intensity"];

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Graphics", "Real-time graphics feature toggles and quality")
        .setting(
            "bloom_enabled",
            SchemaEntry::new("Enable bloom glow effect on bright areas", true)
                .label("Bloom")
                .page("Bloom")
                .tag(super::TAG_TOOL_WRITABLE)
                .field_type(FieldType::Checkbox),
        )
        .setting(
            "bloom_intensity",
            SchemaEntry::new("Intensity of the bloom effect", 1.0_f64)
                .label("Bloom Intensity")
                .page("Bloom")
                .tag(super::TAG_TOOL_WRITABLE)
                .field_type(FieldType::Slider {
                    min: 0.0,
                    max: 5.0,
                    step: 0.1,
                })
                .validator(Validator::float_range(0.0, 5.0)),
        )
        .setting(
            "frame_rate_cap",
            SchemaEntry::new(
                "Most frames a second a standalone game draws in each window. 0 is no cap: vsync (the window's present mode) is then the only limit. It is also the frame time that dynamic resolution (Upscaling: Dynamic) aims for; with no cap, that is the display's refresh interval. Scripts can change it while the game runs (Set Frame Rate Cap). The editor and Play-in-Editor are not capped",
                0_i64,
            )
            .label("Frame Rate Cap (FPS)")
            .tag(super::TAG_TOOL_WRITABLE)
            .page("Frame Rate")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(1000.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(0, 1000)),
        );

    let _ = cfg.register(NS, OWNER, schema);
}
