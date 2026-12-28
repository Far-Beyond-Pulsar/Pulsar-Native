//! The sizes the engine picked for the cells of the open level, for showing them
//! where the level leaves them to the engine.

use std::path::PathBuf;

use engine_backend::scene::level_streaming::StreamingSettings;
use serde_json::Value;

use super::scene::SceneDomain;

/// What a level says of its two sizes, and whether it streams.
const KEYS: [&str; 4] = [
    StreamingSettings::ENABLED_KEY,
    StreamingSettings::SPLIT_KEY,
    StreamingSettings::CELL_SIZE_KEY,
    StreamingSettings::LOAD_RANGE_KEY,
];

/// The sizes a level streams with, as it was last saved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PickedSizes {
    level: PathBuf,
    /// The values of [`KEYS`] they are for.
    said: [Option<Value>; KEYS.len()],
    sizes: StreamingSettings,
}

impl PickedSizes {
    pub(crate) fn new(level: PathBuf, world_settings: &Value, sizes: StreamingSettings) -> Self {
        Self {
            level,
            said: KEYS.map(|key| world_settings.get(key).cloned()),
            sizes,
        }
    }
}

impl SceneDomain {
    /// The sizes that the open level streams with. `None` while they are not
    /// known: the level does not stream, or its settings changed since it was
    /// saved.
    pub(crate) fn picked_sizes(&self) -> Option<StreamingSettings> {
        let picked = self.picked_sizes.as_ref()?;
        let now = KEYS.map(|key| self.world_settings.value(key));
        let same = now == picked.said.each_ref().map(Option::as_ref);
        (same && self.current_scene.as_ref() == Some(&picked.level)).then_some(picked.sizes)
    }
}

#[cfg(test)]
mod tests {
    use super::{PickedSizes, SceneDomain};
    use engine_backend::scene::level_streaming::StreamingSettings;
    use serde_json::json;

    #[test]
    fn sizes_are_known_only_for_the_level_as_it_was_saved() {
        let saved = json!({"level_streaming": true, "streaming_cell_size": "auto"});
        let sizes = StreamingSettings {
            cell_size: 128.0,
            load_range: 512.0,
        };
        let mut scene = SceneDomain::default();
        scene.current_scene = Some("town.level".into());
        for (key, value) in saved.as_object().unwrap() {
            scene.world_settings.set_value(key, Some(value.clone()));
        }
        assert_eq!(scene.picked_sizes(), None);
        scene.picked_sizes = Some(PickedSizes::new("town.level".into(), &saved, sizes));
        assert_eq!(scene.picked_sizes(), Some(sizes));

        let range = StreamingSettings::LOAD_RANGE_KEY;
        scene.world_settings.set_value(range, Some(json!(90.0)));
        assert_eq!(scene.picked_sizes(), None, "the cells depend on the range");
        scene.world_settings.set_value(range, None);
        assert_eq!(scene.picked_sizes(), Some(sizes));

        scene.current_scene = Some("other.level".into());
        assert_eq!(scene.picked_sizes(), None);
    }
}
