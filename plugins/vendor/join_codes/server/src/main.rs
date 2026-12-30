//! `join_relay`: gives games their join codes. See the plugin's README.

use std::net::SocketAddr;

use anyhow::Result;
use clap::Parser;
use join_codes::Limits;
use join_relay::Relay;

/// The relay server that gives games their join codes.
#[derive(Parser)]
struct Options {
    /// The UDP address to listen on.
    #[arg(long, env = "JOIN_RELAY_BIND", default_value = "0.0.0.0:7000")]
    bind: SocketAddr,
    /// Most games at once.
    #[arg(long, env = "JOIN_RELAY_GAMES", default_value_t = Limits::default().games)]
    games: usize,
    /// Most kilobytes a second passed on for one game, both ways. Games whose
    /// players reach each other directly use next to nothing.
    #[arg(
        long,
        env = "JOIN_RELAY_KB_PER_S",
        default_value_t = Limits::default().bytes_per_s / 1024
    )]
    kb_per_s: u64,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env();
    tracing_subscriber::fmt()
        .with_env_filter(filter.unwrap_or_else(|_| "info".into()))
        .init();
    let options = Options::parse();
    let limits = Limits {
        games: options.games,
        bytes_per_s: options.kb_per_s * 1024,
        ..Limits::default()
    };
    let mut relay = Relay::new(options.bind, limits)?;
    relay
        .run(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}
