//! Which relay gives out the codes (`project.join_codes`).

use engine_state::settings::{
    ConfigManager, FieldType, NamespaceSchema, SchemaEntry, global_config,
};

const NAMESPACE: &str = "project";
const OWNER: &str = "join_codes";
const RELAY: &str = "relay";
/// Used in place of the setting: a server and a test need no project of their
/// own for it.
pub const VARIABLE: &str = "PULSAR_JOIN_RELAY";

/// The relay as `host` or `host:port`, if there is one.
pub(crate) fn relay() -> Option<String> {
    let given = std::env::var(VARIABLE).ok();
    let relay = given.or_else(|| {
        let setting = global_config().get(NAMESPACE, OWNER, RELAY).ok()?;
        Some(setting.as_str().ok()?.to_owned())
    })?;
    let relay = relay.trim();
    (!relay.is_empty()).then(|| relay.to_owned())
}

pub(crate) fn register(config: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Join Codes", "Joining a game by a code").setting(
        RELAY,
        SchemaEntry::new(
            "The relay server that gives out join codes: a name or address, with a port if it is not 7000. Empty: no join codes",
            "",
        )
        .label("Relay Server")
        .page("Relay")
        .field_type(FieldType::TextInput {
            placeholder: Some("relay.example.com".into()),
            multiline: false,
        }),
    );
    let _ = config.register(NAMESPACE, OWNER, schema);
}
