use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "discord";
/// What the person's Discord profile shows while the editor runs.
pub const STATUS: &str = "status";

/// Nothing is sent to Discord.
pub const STATUS_OFF: &str = "off";
/// Only the name "Pulsar": no project, tab, file or time.
pub const STATUS_PULSAR: &str = "pulsar";
/// The project name, the open tab and the file name.
pub const STATUS_NAMES: &str = "names";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Discord", "What Discord shows while you use the editor")
        .setting(
            STATUS,
            SchemaEntry::new(
                "What your Discord profile shows. Project and file names are visible to anyone who can see your profile.",
                STATUS_PULSAR,
            )
            .label("Discord Status")
            .page("Discord")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Off", STATUS_OFF),
                    DropdownOption::new("Only \"Pulsar\"", STATUS_PULSAR),
                    DropdownOption::new("Project and File Names", STATUS_NAMES),
                ],
            })
            .validator(Validator::string_one_of([
                STATUS_OFF,
                STATUS_PULSAR,
                STATUS_NAMES,
            ])),
        );

    let _ = cfg.register(NS, OWNER, schema);
}
