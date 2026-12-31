//! A worse network than the one at hand: a [`Datagrams`] that loses and
//! delays what passes through it, both ways, for tests and load tests.

use crate::clock::{self, Instant};
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use crate::udp::{Datagrams, HEADERS, MAX_DATAGRAM};

/// How bad the link is, in each direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LinkQuality {
    /// The share of datagrams lost, 0 to 1.
    pub loss: f64,
    /// How long a datagram takes, at least.
    pub latency: Duration,
    /// How much longer it may take, at most. Order is kept.
    pub jitter: Duration,
    /// Bytes a second that pass, IP and UDP headers included; 0: any number.
    /// The others wait their turn.
    pub bytes_per_s: u64,
    /// The longest wait; a datagram that would wait longer is lost.
    pub queue: Duration,
}

struct Travelling {
    due: Instant,
    bytes: Vec<u8>,
    peer: SocketAddr,
}

/// One direction of the link.
#[derive(Default)]
struct Path {
    queue: VecDeque<Travelling>,
    /// When everything sent so far is through the narrowest part.
    free: Option<Instant>,
}

impl Path {
    /// How long until a datagram of `length` bytes sent now is through the
    /// narrowest part. `None`: it is lost.
    fn squeeze(&mut self, length: usize, quality: &LinkQuality, now: Instant) -> Option<Duration> {
        if quality.bytes_per_s == 0 {
            return Some(Duration::ZERO);
        }
        let free = self.free.map_or(now, |free| free.max(now));
        if free - now > quality.queue {
            return None;
        }
        let takes = (length + HEADERS) as f64 / quality.bytes_per_s as f64;
        let through = free + Duration::from_secs_f64(takes);
        self.free = Some(through);
        Some(through - now)
    }

    fn push(&mut self, bytes: &[u8], peer: SocketAddr, delay: Duration, now: Instant) {
        let mut due = now + delay;
        if let Some(last) = self.queue.back() {
            due = due.max(last.due);
        }
        self.queue.push_back(Travelling {
            due,
            bytes: bytes.to_vec(),
            peer,
        });
    }

    fn pop(&mut self, now: Instant) -> Option<Travelling> {
        self.queue.pop_front_if(|first| first.due <= now)
    }
}

/// `inner`, seen through a link of the given [`LinkQuality`]. Datagrams that
/// have waited their time leave on the next call, so poll it often.
pub struct LinkSim<D> {
    inner: D,
    quality: LinkQuality,
    random: u64,
    outward: Path,
    inward: Path,
}

impl<D: Datagrams> LinkSim<D> {
    /// The same `seed` loses the same datagrams.
    pub fn new(inner: D, quality: LinkQuality, seed: u64) -> Self {
        Self {
            inner,
            quality,
            random: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            outward: Path::default(),
            inward: Path::default(),
        }
    }

    /// 0 to 1.
    fn chance(&mut self) -> f64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        (self.random >> 11) as f64 / (1u64 << 53) as f64
    }

    /// `None`: lost.
    fn delay(&mut self) -> Option<Duration> {
        if self.chance() < self.quality.loss {
            return None;
        }
        Some(self.quality.latency + self.quality.jitter.mul_f64(self.chance()))
    }

    fn deliver_outward(&mut self, now: Instant) -> io::Result<()> {
        while let Some(datagram) = self.outward.pop(now) {
            self.inner.send_to(&datagram.bytes, datagram.peer)?;
        }
        Ok(())
    }
}

impl<D: Datagrams> Datagrams for LinkSim<D> {
    fn room(&self) -> usize {
        self.inner.room()
    }

    fn headers(&self) -> usize {
        self.inner.headers()
    }

    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        let now = clock::now();
        let through = self.outward.squeeze(buf.len(), &self.quality, now);
        if let (Some(through), Some(delay)) = (through, self.delay()) {
            self.outward.push(buf, to, through + delay, now);
        }
        self.deliver_outward(now)?;
        Ok(buf.len())
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let now = clock::now();
        self.deliver_outward(now)?;
        let mut incoming = [0u8; MAX_DATAGRAM + 1];
        while let Ok((length, from)) = self.inner.recv_from(&mut incoming) {
            let through = self.inward.squeeze(length, &self.quality, now);
            if let (Some(through), Some(delay)) = (through, self.delay()) {
                (self.inward).push(&incoming[..length], from, through + delay, now);
            }
        }
        let Some(datagram) = self.inward.pop(now) else {
            return Err(io::ErrorKind::WouldBlock.into());
        };
        let length = datagram.bytes.len().min(buf.len());
        buf[..length].copy_from_slice(&datagram.bytes[..length]);
        Ok((length, datagram.peer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp::tests::{addr, shim_pair, B};

    fn received(link: &mut impl Datagrams) -> Vec<u8> {
        let mut buf = [0u8; 8];
        std::iter::from_fn(|| link.recv_from(&mut buf).ok().map(|_| buf[0])).collect()
    }

    #[test]
    fn a_datagram_takes_the_latency_and_keeps_its_place() {
        let (near, mut far, _) = shim_pair(0, 0, 0);
        let quality = LinkQuality {
            latency: Duration::from_millis(30),
            jitter: Duration::from_millis(20),
            ..LinkQuality::default()
        };
        let mut near = LinkSim::new(near, quality, 1);
        for i in 0..20u8 {
            near.send_to(&[i], addr(B)).expect("the shim takes it");
        }
        assert!(received(&mut far).is_empty(), "nothing arrives at once");
        std::thread::sleep(Duration::from_millis(60));
        assert!(received(&mut near).is_empty());
        assert_eq!(received(&mut far), (0..20).collect::<Vec<u8>>());

        far.send_to(&[7], addr(B)).expect("the shim takes it");
        assert!(received(&mut near).is_empty(), "delayed inward too");
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(received(&mut near), [7]);
    }

    #[test]
    fn a_narrow_link_makes_datagrams_wait_and_loses_what_does_not_fit() {
        let (near, mut far, _) = shim_pair(0, 0, 0);
        let quality = LinkQuality {
            bytes_per_s: 10_000,
            queue: Duration::from_millis(30),
            ..LinkQuality::default()
        };
        let mut near = LinkSim::new(near, quality, 1);
        // One takes 10 ms: the fifth and those after it would wait too long.
        for i in 0..10u8 {
            near.send_to(&[i; 72], addr(B)).expect("the shim takes it");
        }
        assert!(received(&mut far).is_empty(), "the first is on its way");
        std::thread::sleep(Duration::from_millis(60));
        assert!(received(&mut near).is_empty());
        assert_eq!(received(&mut far), [0, 1, 2, 3]);
    }

    #[test]
    fn loses_the_share_it_is_told_to_in_both_directions() {
        let (near, mut far, _) = shim_pair(0, 0, 0);
        let quality = LinkQuality {
            loss: 0.25,
            ..LinkQuality::default()
        };
        let mut near = LinkSim::new(near, quality, 7);
        for _ in 0..4000 {
            near.send_to(&[1], addr(B)).expect("the shim takes it");
            far.send_to(&[1], addr(B)).expect("the shim takes it");
        }
        // 4000 draws: a standard deviation of 27.
        for kept in [received(&mut far).len(), received(&mut near).len()] {
            assert!((2850..=3150).contains(&kept), "{kept} of 4000 arrived");
        }
    }
}
