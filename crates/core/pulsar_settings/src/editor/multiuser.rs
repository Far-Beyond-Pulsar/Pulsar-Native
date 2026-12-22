//! What a person brings to every shared session, in any project.

use pulsar_config::{ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "editor";
pub const OWNER: &str = "multiuser";
pub const DISPLAY_NAME: &str = "display_name";
pub const COLOR: &str = "color";
pub const SHOW_CURSORS: &str = "show_cursors";
pub const SHOW_NAMES: &str = "show_names";
pub const SHOW_CAMERAS: &str = "show_cameras";

/// The colours offered, as `(value, label, 0x00RRGGBB)`. `auto` picks one from
/// the participant's name.
pub const COLORS: [(&str, &str, u32); 8] = [
    ("red", "Red", 0xE5484D),
    ("blue", "Blue", 0x3E63DD),
    ("green", "Green", 0x30A46C),
    ("orange", "Orange", 0xF76B15),
    ("purple", "Purple", 0x8E4EC6),
    ("teal", "Teal", 0x12A594),
    ("pink", "Pink", 0xD6409F),
    ("brown", "Brown", 0xAB6400),
];

fn toggle(label: &str, description: &str) -> SchemaEntry {
    SchemaEntry::new(description, true)
        .label(label)
        .page("Multi user")
        .field_type(FieldType::Checkbox)
}

pub fn register(cfg: &'static ConfigManager) {
    let colors = std::iter::once(DropdownOption::new("Automatic", "auto"))
        .chain(
            COLORS
                .iter()
                .map(|(value, label, _)| DropdownOption::new(*label, *value)),
        )
        .collect();
    let schema = NamespaceSchema::new("Multi user", "How others see you in a shared session")
        .setting(
            DISPLAY_NAME,
            SchemaEntry::new(
                "The name others see for you in a shared session. Empty: your account's name",
                "",
            )
            .label("Display Name")
            .page("Multi user")
            .field_type(FieldType::TextInput {
                placeholder: Some("Your account's name".into()),
                multiline: false,
            }),
        )
        .setting(
            COLOR,
            SchemaEntry::new("The colour others see your cursor, selection and camera in. Applies from the next session", "auto")
                .label("Colour")
                .page("Multi user")
                .field_type(FieldType::Dropdown { options: colors }),
        )
        .setting(SHOW_CURSORS, toggle("Show Others' Cursors", "Draw other people's carets and selections in text fields"))
        .setting(SHOW_NAMES, toggle("Show Others' Names", "Label other people's cursors and cameras with their names"))
        .setting(SHOW_CAMERAS, toggle("Show Others' Cameras", "Draw other people's editor cameras in the level viewport"));
    let _ = cfg.register(NS, OWNER, schema);
}
