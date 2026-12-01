use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "vr";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("VR", "Editing in virtual reality").setting(
        "dominant_hand",
        SchemaEntry::new(
            "The hand that points and holds the cursor. The other carries the panels",
            "right",
        )
        .label("Dominant Hand")
        .page("VR")
        .field_type(FieldType::Dropdown {
            options: vec![
                DropdownOption::new("Right", "right"),
                DropdownOption::new("Left", "left"),
            ],
        })
        .validator(Validator::string_one_of(["right", "left"])),
    );

    let _ = cfg.register(NS, OWNER, schema);
}
