//! The World Settings of where a level's player begins
//! (`pulsar_game`'s role spawning reads it).

use pulsar_traits::roles::PLAYER_START_KEY;

use crate::extend::{WorldSettingField, WorldSettingKind};

inventory::submit! {
    WorldSettingField {
        origin: pulsar_plugins::engine_origin!(),
        id: "player.start",
        section: "Player Start",
        section_title: || rust_i18n::t!("LevelEditor.PlayerStart.Title").into_owned(),
        label: || rust_i18n::t!("LevelEditor.PlayerStart.Position").into_owned(),
        order: 0,
        key: PLAYER_START_KEY,
        kind: WorldSettingKind::Vector3 {
            default: [0.0; 3],
            unit: "m",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::PLAYER_START_KEY;
    use crate::extend::{world_setting_fields, WorldSettingKind};
    use crate::world_settings_data::WorldSettingsData;
    use serde_json::json;

    #[test]
    fn world_settings_offers_the_player_start_the_runtime_reads() {
        let field = world_setting_fields()
            .into_iter()
            .find(|field| field.key == PLAYER_START_KEY)
            .expect("a Player Start field");
        assert!(matches!(
            field.kind,
            WorldSettingKind::Vector3 { default, .. } if default == [0.0; 3]
        ));

        let mut settings = WorldSettingsData::default();
        settings.set_value(field.key, Some(json!([4.0, 1.0, 2.0])));
        let level = json!({ "world_settings": serde_json::to_value(&settings).unwrap() });
        let read = pulsar_traits::roles::world_settings_of(&level.to_string());
        assert_eq!(read[PLAYER_START_KEY], json!([4.0, 1.0, 2.0]));
    }
}
