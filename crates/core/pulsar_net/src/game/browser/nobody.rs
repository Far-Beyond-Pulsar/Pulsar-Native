//! The same where there is no socket: a page serves nobody.

use std::io;
use std::net::SocketAddr;

use crate::game::host::Through;
use crate::udp::Datagrams;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum Handle {}

pub(in crate::game) enum Browsers {}

pub(in crate::game) struct Session {
    pub handle: Handle,
    pub peer: Option<u32>,
}

impl Browsers {
    pub fn session(&mut self, _: Handle) -> Option<&mut Session> {
        match *self {}
    }

    pub fn players(&mut self) -> std::iter::Empty<(u32, &mut Session)> {
        match *self {}
    }

    pub fn take(&mut self, _: &mut dyn Datagrams, _: &[u8], _: SocketAddr, _: u64) {
        match *self {}
    }

    pub fn step(
        &mut self,
        _: &mut dyn Datagrams,
        _: u64,
        _: impl FnMut(&mut Through<'_>, &mut [u8], SocketAddr),
    ) -> Vec<u32> {
        match *self {}
    }
}

impl Session {
    pub fn room(&self) -> usize {
        match self.handle {}
    }

    pub fn around(&self) -> usize {
        match self.handle {}
    }

    pub fn end(&mut self, _: &mut dyn Datagrams, _: u64) {
        match self.handle {}
    }

    pub fn send(&mut self, _: &mut dyn Datagrams, _: &[u8]) -> io::Result<usize> {
        match self.handle {}
    }
}
