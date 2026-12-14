//! The editor's VR preferences (`editor.vr` settings), which Editor Settings
//! also shows.

use engine_state::settings::{global_config, NS_EDITOR};
use pulsar_vr::Handedness;

const OWNER: &str = "vr";
const DOMINANT_HAND: &str = "dominant_hand";

fn name(handedness: Handedness) -> &'static str {
    match handedness {
        Handedness::Right => "right",
        Handedness::Left => "left",
    }
}

fn named(value: &str) -> Handedness {
    if value == name(Handedness::Left) {
        Handedness::Left
    } else {
        Handedness::Right
    }
}

/// The chosen dominant hand; right where nothing is set.
pub fn handedness() -> Handedness {
    global_config()
        .get(NS_EDITOR, OWNER, DOMINANT_HAND)
        .ok()
        .and_then(|value| value.as_str().ok().map(named))
        .unwrap_or_default()
}

/// Choose the dominant hand, and remember it.
pub fn set_handedness(handedness: Handedness) {
    if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
        OWNER,
        DOMINANT_HAND,
        engine_state::ConfigValue::String(name(handedness).to_owned()),
    ) {
        tracing::warn!(%error, "could not save the VR dominant hand");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_reads_back_and_anything_else_is_right_handed() {
        for mode in [Handedness::Left, Handedness::Right] {
            assert_eq!(named(name(mode)), mode);
        }
        assert_eq!(named("both"), Handedness::Right);
    }
}
