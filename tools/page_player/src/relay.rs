//! A way that loses datagrams, for a browser: it has no `LinkSim` in it.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};

use pulsar_net::game::bind;
use pulsar_net::link_sim::{LinkQuality, LinkSim};
use pulsar_net::udp::Datagrams;

use crate::Result;

/// Passes on what comes to its address to the server, and back.
pub struct Relay {
    door: UdpSocket,
    server: SocketAddr,
    quality: LinkQuality,
    /// The way to the server of each who came.
    ways: HashMap<SocketAddr, LinkSim<UdpSocket>>,
}

impl Relay {
    pub fn open(server: SocketAddr, quality: LinkQuality) -> Result<Self> {
        Ok(Self {
            door: bind(([127, 0, 0, 1], 0).into())?,
            server,
            quality,
            ways: HashMap::new(),
        })
    }

    pub fn address(&self) -> Result<SocketAddr> {
        Ok(self.door.local_addr()?)
    }

    /// Pass on what waits.
    pub fn turn(&mut self) -> Result<()> {
        let mut bytes = [0; 2048];
        while let Ok((length, from)) = self.door.recv_from(&mut bytes) {
            if !self.ways.contains_key(&from) {
                let socket = bind(([127, 0, 0, 1], 0).into())?;
                let way = LinkSim::new(socket, self.quality, from.port().into());
                self.ways.insert(from, way);
            }
            if let Some(way) = self.ways.get_mut(&from) {
                // Lost is lost.
                let _ = way.send_to(&bytes[..length], self.server);
            }
        }
        for (to, way) in &mut self.ways {
            while let Ok((length, _)) = way.recv_from(&mut bytes) {
                let _ = self.door.send_to(&bytes[..length], to);
            }
        }
        Ok(())
    }
}
