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
            "camera_look_sensitivity",
            SchemaEntry::new("How far the view turns as you move the mouse with the right button held: 1 is the usual amount", 1.0_f64)
                .label("Look Sensitivity")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.1),
                    max: Some(5.0),
                    step: Some(0.1),
                })
                .validator(Validator::float_range(0.1, 5.0)),
        )
        .setting(
            "camera_smoothing",
            SchemaEntry::new("How much the fly camera eases into and out of moves and mouse turns: 1 is the usual amount, 0 is off", 1.0_f64)
                .label("Camera Smoothing")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.0),
                    max: Some(3.0),
                    step: Some(0.25),
                })
                .validator(Validator::float_range(0.0, 3.0)),
        )
        .setting(
            "camera_near_clip",
            SchemaEntry::new("The nearest distance the free camera draws, in metres. Raise it if far surfaces flicker", 0.1_f64)
                .label("Near Clip")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.01),
                    max: Some(100.0),
                    step: Some(0.1),
                })
                .validator(Validator::float_range(0.01, 100.0)),
        )
        .setting(
            "camera_far_clip",
            SchemaEntry::new("How far the free camera's fog and other distance effects reach, in metres. Geometry farther away is still drawn", 10000.0_f64)
                .label("Far Clip")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(100.0),
                    max: Some(1000000.0),
                    step: Some(100.0),
                })
                .validator(Validator::float_range(100.0, 1000000.0)),
        )
        .setting(
            "gizmo_space",
            SchemaEntry::new(
                "The axes the move and rotate handles follow: the selected object's, the world's or its parent's (X in the level editor)",
                "local",
            )
            .label("Gizmo Orientation")
            .page("Viewport")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Local", "local"),
                    DropdownOption::new("World", "world"),
                    DropdownOption::new("Parent", "parent"),
                ],
            }),
        )
        .setting(
            "gizmo_pivot",
            SchemaEntry::new(
                "Where the handles stand when several objects are selected",
                "average",
            )
            .label("Gizmo Pivot")
            .page("Viewport")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Average", "average"),
                    DropdownOption::new("Bounds centre", "bounds"),
                    DropdownOption::new("Active object", "active"),
                    DropdownOption::new("Individual pivots", "individual"),
                ],
            }),
        )
        .setting(
            "location_snap",
            SchemaEntry::new("Translation snap increment. 0 turns snapping off", 1.0_f64)
                .label("Location Snap")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.0),
                    max: Some(1000.0),
                    step: Some(0.1),
                })
                .validator(Validator::float_range(0.0, 1000.0)),
        )
        .setting(
            "snap_typed_values",
            SchemaEntry::new(
                "Round a position typed into the properties panel (on Enter or on leaving the field) and stepped by its buttons to the Location Snap increment",
                false,
            )
            .label("Snap Typed Positions")
            .page("Viewport")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "rotation_snap",
            SchemaEntry::new("Rotation snap increment in degrees. 0 turns snapping off", 15.0_f64)
                .label("Rotation Snap")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.0),
                    max: Some(360.0),
                    step: Some(1.0),
                })
                .validator(Validator::float_range(0.0, 360.0)),
        )
        .setting(
            "scale_snap",
            SchemaEntry::new("Scale snap increment. 0 turns snapping off", 0.1_f64)
                .label("Scale Snap")
                .page("Viewport")
                .field_type(FieldType::NumberInput {
                    min: Some(0.0),
                    max: Some(10.0),
                    step: Some(0.01),
                })
                .validator(Validator::float_range(0.0, 10.0)),
        )
        .setting(
            "max_fps",
            SchemaEntry::new(
                "The most frames a second a viewport draws. 0 sets no limit: it draws as fast as the graphics card can, and the window always shows the newest frame. Set your display's rate or less to save power",
                0.0_f64,
            )
            .label("Frame Rate Limit")
            .page("Viewport")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(1000.0),
                step: Some(1.0),
            })
            .validator(Validator::float_range(0.0, 1000.0)),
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
                "Frames a second a focused viewport draws when only content that moves on its own changes (wind, water, particles); a camera move, an edit or streaming content always draws at full rate. 0 draws them at full rate too (see Frame Rate Limit)",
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
            "free_hidden_while_playing",
            SchemaEntry::new(
                "While a game plays in the editor, free the video memory of viewports the Game tab covers, before the game loads. They are built again when shown or when the game stops, which takes seconds. Turn off to switch back and forth without that wait, on a card with room for both",
                true,
            )
            .label("Free Hidden Viewports While Playing")
            .page("Viewport")
            .field_type(FieldType::Checkbox),
        );
    let _ = cfg.register(NS, OWNER, schema);
}
