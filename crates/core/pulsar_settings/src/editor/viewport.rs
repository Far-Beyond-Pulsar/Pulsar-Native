use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "viewport";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Viewport", "Level editor camera and transform snapping")
        .setting(
            "camera_move_speed",
            SchemaEntry::new("Fly camera movement speed", 10.0_f64)
                .label("Camera Speed")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(1.0),
                    max: None,
                    step: Some(1.0),
                })
                .validator(Validator::custom(|value| {
                    let speed = value.as_float().map_err(|error| error.to_string())?;
                    if speed.is_finite() && (1.0..=f32::MAX as f64).contains(&speed) {
                        Ok(())
                    } else {
                        Err(
                            "camera speed must be finite and between 1 and the maximum supported value"
                                .to_owned(),
                        )
                    }
                })),
        )
        .setting(
            "location_snap",
            SchemaEntry::new("Translation snap increment", 1.0_f64)
                .label("Location Snap")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.01),
                    max: Some(1000.0),
                    step: Some(0.1),
                })
                .validator(Validator::float_range(0.01, 1000.0)),
        )
        .setting(
            "rotation_snap",
            SchemaEntry::new("Rotation snap increment in degrees", 15.0_f64)
                .label("Rotation Snap")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.1),
                    max: Some(360.0),
                    step: Some(1.0),
                })
                .validator(Validator::float_range(0.1, 360.0)),
        )
        .setting(
            "scale_snap",
            SchemaEntry::new("Scale snap increment", 0.1_f64)
                .label("Scale Snap")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.01),
                    max: Some(10.0),
                    step: Some(0.01),
                })
                .validator(Validator::float_range(0.01, 10.0)),
        )
        .setting(
            "reduce_unfocused",
            SchemaEntry::new(
                "Draw a viewport slower while its window is not focused (see Unfocused Viewport FPS). Turn this off to keep every visible window at full rate, for example to watch a second editor beside the one you are using in a shared editing session. A minimized window or a hidden tab always draws nothing",
                true,
            )
            .label("Reduce Frame Rate When Unfocused")
            .page("Viewport")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "unfocused_fps",
            SchemaEntry::new(
                "Frames a second a visible viewport draws while its window is not focused (0 pauses it until the window is focused again). A minimized window or a hidden tab draws nothing",
                8.0_f64,
            )
            .label("Unfocused Viewport FPS")
            .page("Viewport")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(240.0),
                step: Some(1.0),
            })
            .validator(Validator::float_range(0.0, 240.0)),
        )
        .setting(
            "ambient_fps",
            SchemaEntry::new(
                "Frames a second a focused viewport draws when only content that moves on its own changes (wind, water, particles); a camera move, an edit or streaming content always draws at the display's rate. 0 keeps the display's rate: the viewport free-runs",
                15.0_f64,
            )
            .label("Idle Animation FPS")
            .page("Viewport")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(240.0),
                step: Some(1.0),
            })
            .validator(Validator::float_range(0.0, 240.0)),
        )
        .setting(
            "hidden_release_seconds",
            SchemaEntry::new(
                "Seconds a level tab may stay hidden before its renderer's video memory is freed (the scene stays; showing the tab builds the renderer again, which takes seconds). While set, tabs that start hidden build only when shown. 0 keeps every tab's renderer built",
                0.0_f64,
            )
            .label("Free Hidden Tabs After (s)")
            .page("Viewport")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(3600.0),
                step: Some(5.0),
            })
            .validator(Validator::float_range(0.0, 3600.0)),
        )
        .setting(
            "release_during_play",
            SchemaEntry::new(
                "Whether Play frees the video memory of hidden viewports, so the game's renderer does not need a second copy of it. When memory is short: only if the game's renderer would not fit (needs the system's video memory budget, read on Windows). Stop then builds the freed viewports again, which takes seconds. A viewport visible beside the game keeps drawing",
                "when_low",
            )
            .label("Free Hidden Viewports In Play")
            .page("Viewport")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("When memory is short", "when_low"),
                    DropdownOption::new("Always", "always"),
                    DropdownOption::new("Never", "never"),
                ],
            })
            .validator(Validator::string_one_of(["when_low", "always", "never"])),
        );
    let _ = cfg.register(NS, OWNER, schema);
}
