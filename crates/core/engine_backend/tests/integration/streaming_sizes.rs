//! The sizes the engine picks for a level that leaves them to it.
//!
//! The objects are of `super::level_streaming`'s class `StreamingBlock`.

use std::collections::HashSet;

use engine_backend::scene::level_streaming::{cook, cooked_path, open_cooked, StreamingSettings};
use engine_backend::scene::{PreparedLevelFile, RuntimeLevel};
use pulsar_class::ClassRegistry;
use serde_json::{json, Value};

/// A field of blocks 25 m apart: too dense for the largest cells, and not for
/// the default ones.
const SIDE: usize = 60;

fn automatic() -> String {
    let objects: Vec<Value> = (0..SIDE * SIDE)
        .map(|n| {
            let id = format!("block_{n}");
            let [x, z] = [n / SIDE, n % SIDE].map(|at| at as f64 * 25.0);
            json!({
                "id": id, "name": id, "object_type": "Empty", "parent": null,
                "transform": {"position": [x, 0.0, z], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
                "visible": true, "locked": false, "props": {},
                "component_instances": [{"class_name": "StreamingBlock", "data": {"radius": 1.0}}],
            })
        })
        .collect();
    json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true,
            "streaming_cell_size": "auto",
            "streaming_load_range": "auto",
        },
    })
    .to_string()
}

fn prepare(level: &str) -> PreparedLevelFile {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    std::fs::write(&path, level).unwrap();
    RuntimeLevel::prepare(&path, &ClassRegistry::default()).unwrap()
}

const PICKED: StreamingSettings = StreamingSettings {
    cell_size: 128.0,
    load_range: 512.0,
};

#[test]
fn a_package_has_the_sizes_of_the_level_in_memory() {
    let classes = ClassRegistry::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.level");
    let level = automatic();
    std::fs::write(&path, &level).unwrap();
    let cooked = cook(level.as_bytes(), &classes).unwrap().unwrap();
    std::fs::write(cooked_path(&path), cooked).unwrap();
    let (_, cells) = open_cooked(&path, &classes).unwrap().unwrap();
    assert_eq!(cells.settings(), PICKED);
}

#[test]
fn a_saved_game_has_the_sizes_of_a_new_one() {
    // Few enough are left that they alone would get the largest cells.
    let kept: HashSet<String> = (100..SIDE * SIDE).map(|n| format!("block_{n}")).collect();
    for settled in [false, true] {
        let mut level = prepare(&automatic());
        if settled {
            level.settle_streaming_sizes();
            assert_eq!(level.world_settings()["streaming_cell_size"], json!(128.0));
        }
        let cells = level.split_for_streaming(&kept).unwrap();
        assert_eq!(cells.objects(), 100);
        assert_eq!(cells.settings(), PICKED);
    }
}

/// The editor writes down what was picked. A game goes by that, so that all
/// machines and all saved games of a level agree, and the editor looks again
/// each time the level is saved.
#[test]
fn a_game_has_the_size_that_was_picked_and_a_save_looks_again() {
    let mut level: Value = serde_json::from_str(&automatic()).unwrap();
    level["world_settings"][StreamingSettings::PICKED_KEY] = json!(64.0);
    let mut level = prepare(&level.to_string());
    assert_eq!(level.streaming_report().unwrap().sizes, PICKED);
    let cells = level.split_for_streaming(&HashSet::new()).unwrap();
    assert_eq!(cells.settings(), StreamingSettings::DEFAULT);
}
