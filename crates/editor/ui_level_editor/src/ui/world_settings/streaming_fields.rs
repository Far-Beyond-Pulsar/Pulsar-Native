//! The World Settings of a level that streams
//! (`engine_backend::scene::level_streaming`).

use engine_backend::scene::level_streaming::StreamingSettings;

use crate::extend::{WorldSettingField, WorldSettingKind};

const fn field(
    id: &'static str,
    label: &'static str,
    order: i32,
    key: &'static str,
    kind: WorldSettingKind,
) -> WorldSettingField {
    WorldSettingField {
        origin: pulsar_plugins::engine_origin!(),
        id,
        section: "Level Streaming",
        label,
        order,
        key,
        kind,
    }
}

const fn metres(default: f64) -> WorldSettingKind {
    WorldSettingKind::Number {
        default,
        unit: "m",
        min: Some(1.0),
    }
}

inventory::submit! {
    field(
        "streaming.enabled",
        "Stream Distant Objects",
        0,
        StreamingSettings::ENABLED_KEY,
        WorldSettingKind::Toggle { default: false },
    )
}

inventory::submit! {
    field(
        "streaming.load_range",
        "Load Range",
        10,
        StreamingSettings::LOAD_RANGE_KEY,
        metres(StreamingSettings::DEFAULT.load_range),
    )
}

inventory::submit! {
    field(
        "streaming.cell_size",
        "Cell Size",
        20,
        StreamingSettings::CELL_SIZE_KEY,
        metres(StreamingSettings::DEFAULT.cell_size),
    )
}
