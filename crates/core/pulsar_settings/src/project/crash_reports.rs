//! What a released game leaves on the player's computer when something goes
//! wrong (`project.crash_reports`): its log, and a report of a crash. Nothing
//! is sent anywhere.

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

pub const NS: &str = "project";
pub const OWNER: &str = "crash_reports";

const WRITE_LOG: &str = "write_log";
const LOG_LIMIT_MB: &str = "log_limit_mb";
const WRITE_REPORTS: &str = "write_reports";
const TELL_PLAYER: &str = "tell_player";
const SEND_TO: &str = "send_to";

const PAGE: &str = "Logs and Crash Reports";
const LOG_LIMIT_RANGE: (i64, i64) = (1, 1_000);
const SEND_TO_LENGTH: usize = 200;

/// The group's values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashReports {
    pub write_log: bool,
    /// Most disk the logs take together.
    pub log_limit_mb: u64,
    pub write_reports: bool,
    pub tell_player: bool,
    /// Where players send a report: an address or a web page. Empty: nobody
    /// said.
    pub send_to: String,
}

impl Default for CrashReports {
    fn default() -> Self {
        Self {
            write_log: true,
            log_limit_mb: 50,
            write_reports: true,
            tell_player: true,
            send_to: String::new(),
        }
    }
}

impl CrashReports {
    /// The values in effect; the default for one that is missing or no value of
    /// its setting.
    pub fn from_config(cfg: &ConfigManager) -> Self {
        let default = Self::default();
        let value = |key: &str| cfg.get(NS, OWNER, key).ok();
        let switch = |key: &str, default: bool| {
            value(key)
                .and_then(|value| value.as_bool().ok())
                .unwrap_or(default)
        };
        let (least, most) = LOG_LIMIT_RANGE;
        Self {
            write_log: switch(WRITE_LOG, default.write_log),
            log_limit_mb: value(LOG_LIMIT_MB)
                .and_then(|value| value.as_int().ok())
                .map_or(default.log_limit_mb, |mb| {
                    mb.clamp(least, most).unsigned_abs()
                }),
            write_reports: switch(WRITE_REPORTS, default.write_reports),
            tell_player: switch(TELL_PLAYER, default.tell_player),
            send_to: value(SEND_TO)
                .and_then(|value| value.as_str().ok().map(|text| text.trim().to_owned()))
                .unwrap_or(default.send_to),
        }
    }
}

pub fn register(cfg: &'static ConfigManager) {
    let default = CrashReports::default();
    let switch = |label: &str, description: &str, on: bool| {
        SchemaEntry::new(description, on)
            .label(label)
            .page(PAGE)
            .field_type(FieldType::Checkbox)
    };
    let (least, most) = LOG_LIMIT_RANGE;
    let limit = SchemaEntry::new(
        "Most disk the logs of a released game take together. The oldest go first",
        default.log_limit_mb.cast_signed(),
    )
    .label("Log Limit (MB)")
    .page(PAGE)
    .field_type(FieldType::NumberInput {
        min: Some(least as f64),
        max: Some(most as f64),
        step: Some(1.0),
    })
    .validator(Validator::int_range(least, most));
    let send_to = SchemaEntry::new(
        "Where players should send a crash report: an e-mail address or a web page. The report and the message name it. The game sends nothing by itself",
        default.send_to,
    )
    .label("Send Reports To")
    .page(PAGE)
    .field_type(FieldType::TextInput {
        placeholder: Some("support@example.com".into()),
        multiline: false,
    })
    .validator(Validator::StringMaxLength(SEND_TO_LENGTH));
    let schema = NamespaceSchema::new(
        "Logs and Crash Reports",
        "What a released game writes on the player's computer when something goes wrong",
    )
    .setting(
        WRITE_LOG,
        switch(
            "Write a Log",
            "A released game writes its log to the player's data folder for it, in logs",
            default.write_log,
        ),
    )
    .setting(LOG_LIMIT_MB, limit)
    .setting(
        WRITE_REPORTS,
        switch(
            "Write Crash Reports",
            "A released game that crashes leaves a text file in the player's data folder for it, in crash-reports: what happened, where in the code, and the end of the log",
            default.write_reports,
        ),
    )
    .setting(
        TELL_PLAYER,
        switch(
            "Tell the Player",
            "After a crash, a window says that there is a report and offers to open its folder. On Windows",
            default.tell_player,
        ),
    )
    .setting(SEND_TO, send_to);
    let _ = cfg.register(NS, OWNER, schema);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_and_the_values_agree() {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert_eq!(CrashReports::from_config(cfg), CrashReports::default());
        register(cfg);
        assert_eq!(CrashReports::from_config(cfg), CrashReports::default());

        let owner = cfg.owner_handle(NS, OWNER).unwrap();
        owner.set(WRITE_LOG, false).unwrap();
        owner.set(LOG_LIMIT_MB, 7_i64).unwrap();
        owner.set(WRITE_REPORTS, false).unwrap();
        owner.set(TELL_PLAYER, false).unwrap();
        owner.set(SEND_TO, " a@b.example ").unwrap();
        let changed = CrashReports {
            write_log: false,
            log_limit_mb: 7,
            write_reports: false,
            tell_player: false,
            send_to: "a@b.example".to_owned(),
        };
        assert_eq!(CrashReports::from_config(cfg), changed);
    }
}
