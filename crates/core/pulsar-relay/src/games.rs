//! Join codes for games: players in different homes find each other here, and
//! play through it when their routers do not let them reach each other.
//!
//! What a relay does is `pulsar_net`'s ([`Switchboard`]). This is the program
//! around it: the socket, the clock, the limits and the numbers.

use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pulsar_net::relay::{Limits, Load, Switchboard};
use pulsar_net::udp::Datagrams;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info};

use crate::config::Config;
use crate::metrics::Metrics;

/// How often ends that are gone are forgotten and the numbers are told, when
/// nothing comes in.
const PAUSE: Duration = Duration::from_secs(1);

/// The relay for games, listening.
pub struct Games {
    socket: Socket,
    board: Switchboard,
    told: Load,
}

struct Socket(UdpSocket);

impl Datagrams for Socket {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.0.try_send_to(buf, to)
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.0.try_recv_from(buf)
    }
}

impl Games {
    /// Listen on [`Config::udp_bind`].
    pub fn new(config: &Config) -> Result<Self> {
        let socket = pulsar_net::game::bind(config.udp_bind)
            .with_context(|| format!("Cannot listen on {}", config.udp_bind))?;
        let limits = Limits {
            games: config.max_sessions,
            bytes_per_s: config.relay_bandwidth_limit,
            ..Limits::default()
        };
        Ok(Self {
            socket: Socket(UdpSocket::from_std(socket)?),
            board: Switchboard::new(limits).map_err(|error| anyhow::anyhow!("{error}"))?,
            told: Load::default(),
        })
    }

    /// Where it listens.
    pub fn address(&self) -> Result<SocketAddr> {
        Ok(self.socket.0.local_addr()?)
    }

    /// Serve games until told to stop.
    pub async fn run(mut self, metrics: &Metrics, mut shutdown: mpsc::Receiver<()>) -> Result<()> {
        info!("Join codes for games on {}", self.address()?);
        let started = Instant::now();
        let mut pause = tokio::time::interval(PAUSE);
        loop {
            tokio::select! {
                ready = self.socket.0.readable() => ready?,
                _ = pause.tick() => self.tell(metrics),
                _ = shutdown.recv() => return Ok(()),
            }
            let now = started.elapsed().as_micros() as u64;
            self.board.poll(&mut self.socket, now);
        }
    }

    fn tell(&mut self, metrics: &Metrics) {
        let load = self.board.load();
        let told = std::mem::replace(&mut self.told, load);
        metrics.games_active.set(load.games as f64);
        metrics.game_players_active.set(load.players as f64);
        for (counter, now, before) in [
            (&metrics.game_bytes, load.passed_bytes, told.passed_bytes),
            (
                &metrics.game_datagrams_lost,
                load.over_limit,
                told.over_limit,
            ),
            (
                &metrics.game_wrong_codes,
                load.wrong_codes,
                told.wrong_codes,
            ),
        ] {
            counter.inc_by((now - before) as f64);
        }
        if (load.games, load.players) != (told.games, told.players) {
            debug!(games = load.games, players = load.players, "Games");
        }
    }
}
