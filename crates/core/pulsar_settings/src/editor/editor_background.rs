//! Editor-wide backgrounds for source and node-graph editors.

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

pub const BLUEPRINT_OWNER: &str = "blueprint_editors";
pub const BACKGROUND_IMAGE: &str = "background_image";
pub const BACKGROUND_BLUR: &str = "background_blur";
pub const BACKGROUND_TRANSPARENCY: &str = "background_transparency";
pub const DEFAULT_BACKGROUND_TRANSPARENCY: f64 = 65.0;

pub(super) fn register_blueprints(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Blueprint Editors", "Appearance of shared graph canvases");
    let _ = cfg.register(
        super::NS,
        BLUEPRINT_OWNER,
        settings(schema, "Image behind the graph and grid"),
    );
}

pub(super) fn settings(schema: NamespaceSchema, description: &'static str) -> NamespaceSchema {
    schema
        .setting(
            BACKGROUND_IMAGE,
            SchemaEntry::new(description, "")
                .label("Background Image")
                .page("Background")
                .field_type(FieldType::PathSelector { directory: false }),
        )
        .setting(
            BACKGROUND_BLUR,
            SchemaEntry::new("Blur radius of the image in pixels", 0.0_f64)
                .label("Background Blur")
                .page("Background")
                .field_type(FieldType::Slider {
                    min: 0.,
                    max: 32.,
                    step: 1.,
                })
                .validator(Validator::float_range(0., 32.)),
        )
        .setting(
            BACKGROUND_TRANSPARENCY,
            SchemaEntry::new(
                "How much of the theme shows through the image, from 0 to 100%",
                DEFAULT_BACKGROUND_TRANSPARENCY,
            )
            .label("Background Transparency")
            .page("Background")
            .field_type(FieldType::Slider {
                min: 0.,
                max: 100.,
                step: 1.,
            })
            .validator(Validator::float_range(0., 100.)),
        )
}
