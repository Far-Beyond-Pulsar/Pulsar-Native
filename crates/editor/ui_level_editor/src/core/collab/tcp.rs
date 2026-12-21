//! The editor session's view of `pulsar_net`'s framed TCP: the two wire traits
//! over its client and host, and the names the collab module exports.

use collab::host::ConnId;
use collab::Lane;
use pulsar_net::stream;

use super::{ClientWire, HostWire};

pub use pulsar_net::stream::{
    connect, connect_secure, listen, listen_secure, ClientOpts, Roster, TcpClient as TcpClientWire,
    TcpHost as TcpHostWire,
};

fn net_lane(lane: Lane) -> stream::Lane {
    if lane == Lane::Reliable {
        stream::Lane::Reliable
    } else {
        stream::Lane::Lossy
    }
}

impl ClientWire for TcpClientWire {
    fn send(&mut self, lane: Lane, bytes: &[u8]) {
        profiling::profile_scope!("collab::tcp::queue");
        TcpClientWire::send(self, net_lane(lane), bytes);
    }
    fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        profiling::profile_scope!("collab::tcp::read_frames");
        TcpClientWire::recv(self, out);
    }
    fn is_open(&self) -> bool {
        TcpClientWire::is_open(self)
    }
}

impl HostWire for TcpHostWire {
    fn accept(&mut self) -> Vec<ConnId> {
        profiling::profile_scope!("collab::tcp::accept");
        TcpHostWire::accept(self)
    }
    fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>) {
        profiling::profile_scope!("collab::tcp::read_frames");
        TcpHostWire::recv(self, conn, out);
    }
    fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]) {
        profiling::profile_scope!("collab::tcp::queue");
        TcpHostWire::send(self, conn, net_lane(lane), bytes);
    }
    fn closed(&mut self) -> Vec<ConnId> {
        TcpHostWire::closed(self)
    }
    fn kick(&mut self, conn: ConnId) {
        TcpHostWire::kick(self, conn);
    }
}
