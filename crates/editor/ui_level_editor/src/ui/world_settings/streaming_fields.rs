//! The World Settings of a level that streams
//! (`engine_backend::scene::level_streaming`).

use engine_backend::scene::level_streaming::StreamingSettings;

use crate::extend::{WorldSettingField, WorldSettingKind};

fn section_title() -> String {
    rust_i18n::t!("LevelEditor.Streaming.Title").into_owned()
}

const fn field(
    id: &'static str,
    label: fn() -> String,
    order: i32,
    key: &'static str,
    kind: WorldSettingKind,
) -> WorldSettingField {
    WorldSettingField {
        origin: pulsar_plugins::engine_origin!(),
        id,
        section: "Level Streaming",
        section_title,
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
        || rust_i18n::t!("LevelEditor.Streaming.StreamDistant").into_owned(),
        0,
        StreamingSettings::ENABLED_KEY,
        WorldSettingKind::Toggle { default: false },
    )
}

inventory::submit! {
    field(
        "streaming.load_range",
        || rust_i18n::t!("LevelEditor.Streaming.LoadRange").into_owned(),
        10,
        StreamingSettings::LOAD_RANGE_KEY,
        metres(StreamingSettings::DEFAULT.load_range),
    )
}

inventory::submit! {
    field(
        "streaming.cell_size",
        || rust_i18n::t!("LevelEditor.Streaming.CellSize").into_owned(),
        20,
        StreamingSettings::CELL_SIZE_KEY,
        metres(StreamingSettings::DEFAULT.cell_size),
    )
}
