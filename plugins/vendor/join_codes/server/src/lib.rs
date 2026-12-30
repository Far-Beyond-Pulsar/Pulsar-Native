//! The relay as a program: the socket, the clock and the numbers around a
//! [`Switchboard`]. Players in different homes find each other here, and play
//! through it when their routers do not let them reach each other.

use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use join_codes::{Limits, Load, Switchboard};
use pulsar_net::udp::Datagrams;
use tokio::net::UdpSocket;
use tracing::info;

/// How often ends that are gone are forgotten when nothing comes in.
const PAUSE: Duration = Duration::from_secs(1);
/// How often the log has the numbers, when they are not the same as before.
const REPORT: Duration = Duration::from_secs(60);

/// The relay, listening.
pub struct Relay {
    socket: Socket,
    board: Switchboard,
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

impl Relay {
    /// Listen on `address`. Call it inside a tokio runtime.
    pub fn new(address: SocketAddr, limits: Limits) -> Result<Self> {
        let socket = pulsar_net::game::bind(address)
            .with_context(|| format!("Cannot listen on {address}"))?;
        Ok(Self {
            socket: Socket(UdpSocket::from_std(socket)?),
            board: Switchboard::new(limits).map_err(|error| anyhow::anyhow!("{error}"))?,
        })
    }

    /// Where it listens.
    pub fn address(&self) -> Result<SocketAddr> {
        Ok(self.socket.0.local_addr()?)
    }

    /// What it is doing.
    pub fn load(&self) -> Load {
        self.board.load()
    }

    /// Serve games until `stop` is done.
    pub async fn run(&mut self, stop: impl Future<Output = ()>) -> Result<()> {
        info!("Listening on {}", self.address()?);
        let started = Instant::now();
        let mut pause = tokio::time::interval(PAUSE);
        let (mut told, mut told_at) = (Load::default(), started);
        tokio::pin!(stop);
        loop {
            tokio::select! {
                ready = self.socket.0.readable() => ready?,
                _ = pause.tick() => {}
                () = &mut stop => return Ok(()),
            }
            let now = started.elapsed().as_micros() as u64;
            self.board.poll(&mut self.socket, now);
            if told_at.elapsed() >= REPORT {
                told_at = Instant::now();
                let load = self.board.load();
                if load != told {
                    info!(
                        games = load.games,
                        players = load.players,
                        megabytes = load.passed_bytes / 1_000_000,
                        lost = load.over_limit,
                        wrong_codes = load.wrong_codes,
                        "So far"
                    );
                    told = load;
                }
            }
        }
    }
}
