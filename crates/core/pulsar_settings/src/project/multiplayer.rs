//! Project settings of a networked game (`project.multiplayer`). The server's
//! values win: clients are told those that matter when they join.

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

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
/// The relay for games between homes: key, label, description, page.
pub const RELAY: (&str, &str, &str, &str) = (
    "relay",
    "Relay Server",
    "The pulsar-relay server that gives out join codes, so that players in different homes can play \
     together: a name or address, with a port if it is not 7000. Empty: no join codes",
    "Multiplayer / Connection",
);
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
    let (key, label, description, page) = RELAY;
    schema = schema.setting(
        key,
        SchemaEntry::new(description, "")
            .label(label)
            .page(page)
            .field_type(FieldType::TextInput {
                placeholder: Some("relay.example.com".into()),
                multiline: false,
            }),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
