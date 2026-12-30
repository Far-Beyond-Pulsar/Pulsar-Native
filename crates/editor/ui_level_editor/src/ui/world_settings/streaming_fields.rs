//! The World Settings of a level that streams
//! (`engine_backend::scene::level_streaming`).

use engine_backend::scene::level_streaming::{layers, StreamingSettings};
use level_files::RegionSize;
use serde_json::Value;

use crate::extend::{WorldSettingField, WorldSettingKind};
use crate::scene_edit::split_files::layers_of;
use crate::ui::actions::{ConvertToOneFile, SplitIntoRegions};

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

/// A length that the engine picks from the level's content while it is empty.
const fn metres(default: f64, picked: fn(&Value) -> Option<f64>) -> WorldSettingKind {
    WorldSettingKind::NumberOrAuto {
        default,
        unit: "m",
        min: Some(1.0),
        auto: StreamingSettings::AUTO,
        picked,
        help: || rust_i18n::t!("LevelEditor.Streaming.AutomaticHelp").into_owned(),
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

/// Turned on, the level's files are written another way: a command does that.
fn split(on: bool) -> Box<dyn gpui::Action> {
    if on {
        Box::new(SplitIntoRegions)
    } else {
        Box::new(ConvertToOneFile)
    }
}

inventory::submit! {
    field(
        "streaming.split",
        || rust_i18n::t!("LevelEditor.Menu.SplitIntoRegions").into_owned(),
        5,
        StreamingSettings::SPLIT_KEY,
        WorldSettingKind::Switch { turn: split },
    )
}

// The editor's alone. A level that is open keeps the size it was opened with.
inventory::submit! {
    field(
        "streaming.region_size",
        || rust_i18n::t!("LevelEditor.Streaming.RegionSize").into_owned(),
        7,
        RegionSize::KEY,
        WorldSettingKind::Number {
            default: RegionSize::DEFAULT.metres(),
            unit: "m",
            min: Some(RegionSize::LOWEST.metres()),
        },
    )
}

inventory::submit! {
    field(
        "streaming.load_range",
        || rust_i18n::t!("LevelEditor.Streaming.LoadRange").into_owned(),
        10,
        StreamingSettings::LOAD_RANGE_KEY,
        metres(StreamingSettings::DEFAULT.load_range, |level| {
            Some(StreamingSettings::picked_for(level)?.load_range)
        }),
    )
}

inventory::submit! {
    field(
        "streaming.cell_size",
        || rust_i18n::t!("LevelEditor.Streaming.CellSize").into_owned(),
        20,
        StreamingSettings::CELL_SIZE_KEY,
        metres(StreamingSettings::DEFAULT.cell_size, |level| {
            Some(StreamingSettings::picked_for(level)?.cell_size)
        }),
    )
}

inventory::submit! {
    field(
        "streaming.layers_off",
        || rust_i18n::t!("LevelEditor.Streaming.LayersOff").into_owned(),
        30,
        layers::OFF_AT_START_KEY,
        WorldSettingKind::Names {
            placeholder: || rust_i18n::t!("LevelEditor.Streaming.LayersOffHint").into_owned(),
            known: layers_of,
        },
    )
}
