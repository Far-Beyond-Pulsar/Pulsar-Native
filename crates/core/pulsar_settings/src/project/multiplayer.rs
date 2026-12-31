//! Project settings of a networked game (`project.multiplayer`). The server's
//! values win: clients are told those that matter when they join.

use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "project";
pub const OWNER: &str = "multiplayer";

/// One whole-number setting: key, label, description, page, default, range.
type Entry = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i64,
    i64,
    i64,
);

pub const PORT: Entry = (
    "port",
    "Port",
    "The UDP port a server listens on",
    "Multiplayer / Connection",
    7777,
    1,
    65535,
);
/// What brings players together: key, label, description, page.
pub const SESSION_SERVICE: (&str, &str, &str, &str) = (
    "session_service",
    "Session Service",
    "The service that players find each other with, by its short name. Plugins bring them. Empty: \
     the one that is set up. none: players join by address only",
    "Multiplayer / Session",
);
/// Who may find and join a game that a service announces.
pub const VISIBILITY: &str = "visibility";
pub const VISIBLE_TO_ALL: &str = "public";
pub const VISIBLE_TO_FRIENDS: &str = "friends";
pub const INVITED: &str = "invited";
pub const TIMEOUT_S: Entry = (
    "timeout_s",
    "Timeout (s)",
    "A connection quiet for this long is dropped",
    "Multiplayer / Connection",
    10,
    1,
    600,
);
pub const MAX_PLAYERS: Entry = (
    "max_players",
    "Max Players",
    "Most players connected to a server",
    "Multiplayer / Session",
    16,
    1,
    4096,
);
pub const MAX_PER_ADDRESS: Entry = (
    "max_per_address",
    "Max Players per Address",
    "Most players connected from one internet address, so that one person can't take every place. Players on the server's own machine don't count",
    "Multiplayer / Session",
    8,
    1,
    4096,
);
pub const SEND_RATE_HZ: Entry = (
    "send_rate_hz",
    "Send Rate (Hz)",
    "How often the server sends what changed",
    "Multiplayer / Rates",
    30,
    1,
    240,
);
pub const TICK_RATE_HZ: Entry = (
    "tick_rate_hz",
    "Server Tick Rate (Hz)",
    "How often a dedicated server simulates the world",
    "Multiplayer / Rates",
    30,
    1,
    240,
);
pub const LOG_LIMIT_MB: Entry = (
    "server_log_limit_mb",
    "Server Log Limit (MB)",
    "Most disk a dedicated server's log file takes",
    "Multiplayer / Session",
    50,
    1,
    10_000,
);
pub const KEEP_WORLD_S: Entry = (
    "keep_world_every_s",
    "Keep the World Every (s)",
    "A server that keeps its world writes what changed this often; a crash loses no more than that",
    "Multiplayer / Session",
    5,
    1,
    3600,
);
pub const LAG_COMPENSATION_MS: Entry = (
    "lag_compensation_ms",
    "Lag Compensation (ms)",
    "How far back the server looks for where a player saw the others when they fired. With more, players \
     with a slow connection hit what they aim at, and those they hit may be behind cover already. 0: \
     where everyone is when the server hears of it",
    "Multiplayer / Session",
    400,
    0,
    1000,
);
pub const BUDGET_KB: Entry = (
    "player_budget_kb",
    "Budget per Player (kB/s)",
    "Most state sent to one player",
    "Multiplayer / Bandwidth",
    64,
    1,
    100_000,
);
pub const BURST_KB: Entry = (
    "player_burst_kb",
    "Burst per Player (kB)",
    "How far a player's budget may be saved up",
    "Multiplayer / Bandwidth",
    16,
    1,
    10_000,
);
/// Whether a player without a character is told of what is around where they say
/// they look from.
pub const FREE_VIEW: &str = "free_view";

pub const RADIUS_M: Entry = (
    "relevance_radius_m",
    "Relevance Radius (m)",
    "A player is told about objects this close to their camera",
    "Multiplayer / Interest",
    150,
    1,
    1_000_000,
);
pub const MARGIN_M: Entry = (
    "relevance_margin_m",
    "Exit Margin (m)",
    "How much further an object must go before it is dropped again",
    "Multiplayer / Interest",
    20,
    0,
    1_000_000,
);
pub const CELL_M: Entry = (
    "relevance_cell_m",
    "Cell Size (m)",
    "Objects are sent by cells this big, whole cells at a time; about a third of the radius is best",
    "Multiplayer / Interest",
    50,
    1,
    100_000,
);
pub const MAX_ENTITIES: Entry = (
    "max_entities_per_player",
    "Most Objects per Player",
    "The nearest cells win; 0 is no limit",
    "Multiplayer / Interest",
    0,
    0,
    1_000_000,
);
pub const POSITION_STEP_MM: Entry = (
    "position_step_mm",
    "Position Step (mm)",
    "Positions are sent rounded to this",
    "Multiplayer / Quantisation",
    2,
    1,
    1000,
);

pub fn register(cfg: &'static ConfigManager) {
    let mut schema = NamespaceSchema::new("Multiplayer", "How a networked game runs");
    for (key, label, description, page, default, min, max) in [
        PORT,
        TIMEOUT_S,
        MAX_PLAYERS,
        MAX_PER_ADDRESS,
        SEND_RATE_HZ,
        TICK_RATE_HZ,
        LOG_LIMIT_MB,
        KEEP_WORLD_S,
        LAG_COMPENSATION_MS,
        BUDGET_KB,
        BURST_KB,
        RADIUS_M,
        MARGIN_M,
        CELL_M,
        MAX_ENTITIES,
        POSITION_STEP_MM,
    ] {
        schema = schema.setting(
            key,
            SchemaEntry::new(description, default)
                .label(label)
                .page(page)
                .field_type(FieldType::NumberInput {
                    min: Some(min as f64),
                    max: Some(max as f64),
                    step: Some(1.0),
                })
                .validator(Validator::int_range(min, max)),
        );
    }
    let (key, label, description, page) = SESSION_SERVICE;
    schema = schema.setting(
        key,
        SchemaEntry::new(description, "")
            .label(label)
            .page(page)
            .field_type(FieldType::TextInput {
                placeholder: Some("the one that is set up".into()),
                multiline: false,
            }),
    );
    schema = schema.setting(
        VISIBILITY,
        SchemaEntry::new(
            "Who may find and join a hosted game through the session service. Who knows its \
             address can always join, and the built-in join codes let in anyone who has the code",
            VISIBLE_TO_FRIENDS,
        )
        .label("Who May Join")
        .page("Multiplayer / Session")
        .field_type(FieldType::Dropdown {
            options: vec![
                DropdownOption::new("Everybody", VISIBLE_TO_ALL),
                DropdownOption::new("Friends", VISIBLE_TO_FRIENDS),
                DropdownOption::new("Invited Only", INVITED),
            ],
        }),
    );
    schema = schema.setting(
        FREE_VIEW,
        SchemaEntry::new(
            "A player without a character, such as a spectator, sees what is around their own \
             camera, wherever it is. When off, they see what is around the last place where the \
             server had their character, and nothing nearby before the first",
            true,
        )
        .label("Free Camera without a Character")
        .page("Multiplayer / Interest")
        .field_type(FieldType::Checkbox),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
