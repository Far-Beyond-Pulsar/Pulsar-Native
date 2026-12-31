//! How often one address, and everyone together, may ask for what anybody may
//! ask for: a session, or that the relay fetches a notification.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::Instant;

use axum::http::HeaderMap;

/// Addresses remembered.
const MAX_ADDRESSES: usize = 16_384;

/// How many at once, and how many more each second.
#[derive(Clone, Copy)]
struct Rate {
    most: f64,
    per_s: f64,
}

struct Allowance {
    left: f64,
    as_of: Instant,
}

impl Allowance {
    fn new(rate: &Rate, now: Instant) -> Self {
        Self {
            left: rate.most,
            as_of: now,
        }
    }

    fn refill(&mut self, rate: &Rate, now: Instant) {
        let since = now.saturating_duration_since(self.as_of).as_secs_f64();
        self.left = (self.left + since * rate.per_s).min(rate.most);
        self.as_of = now;
    }

    fn take(&mut self, rate: &Rate, now: Instant) -> bool {
        self.refill(rate, now);
        let may = self.left >= 1.0;
        if may {
            self.left -= 1.0;
        }
        may
    }
}

struct State {
    everyone: Allowance,
    addresses: HashMap<IpAddr, Allowance>,
}

/// Counts what is asked for, by who asks.
pub struct Limits {
    from_one: Rate,
    from_all: Rate,
    state: Mutex<State>,
}

impl Limits {
    fn new((most, per_s): (f64, f64), all: (f64, f64)) -> Self {
        let from_all = Rate {
            most: all.0,
            per_s: all.1,
        };
        Self {
            from_one: Rate { most, per_s },
            from_all,
            state: Mutex::new(State {
                everyone: Allowance::new(&from_all, Instant::now()),
                addresses: HashMap::new(),
            }),
        }
    }

    /// For sessions that are created.
    pub fn for_sessions() -> Self {
        Self::new((10.0, 1.0 / 6.0), (200.0, 20.0))
    }

    /// For notifications. One address may be another relay, with many people.
    pub fn for_notifications() -> Self {
        Self::new((60.0, 1.0), (500.0, 50.0))
    }

    /// Whether `client` may ask once more now. `None`: it is not
    /// known who asks, so only the limit for everyone holds.
    pub fn admits(&self, client: Option<IpAddr>) -> bool {
        self.admits_at(client, Instant::now())
    }

    fn admits_at(&self, client: Option<IpAddr>, now: Instant) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(client) = client.map(customer) {
            if state.addresses.len() >= MAX_ADDRESSES {
                state.addresses.retain(|_, address| {
                    address.refill(&self.from_one, now);
                    address.left < self.from_one.most
                });
            }
            if state.addresses.len() >= MAX_ADDRESSES && !state.addresses.contains_key(&client) {
                return false;
            }
            let address = state.addresses.entry(client);
            let address = address.or_insert_with(|| Allowance::new(&self.from_one, now));
            if !address.take(&self.from_one, now) {
                return false;
            }
        }
        state.everyone.take(&self.from_all, now)
    }
}

/// What one customer of a provider has: an IPv4 address, or an IPv6 /64.
fn customer(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6((ip.to_bits() >> 64 << 64).into()),
        ip => ip,
    }
}

/// Whether `address` is of the network the relay is in: a proxy or load
/// balancer in front of it, or somebody on this machine.
fn is_near(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// Who sent a request that came from `peer`. A proxy near the relay says whom
/// it speaks for, in the last entry of `X-Forwarded-For`; the entries before
/// that, and the header of anybody else, are whatever the client wrote.
/// `None` for one near the relay that does not say.
pub fn client_of(peer: SocketAddr, headers: &HeaderMap) -> Option<IpAddr> {
    if !is_near(peer.ip()) {
        return Some(peer.ip());
    }
    let forwarded = headers.get_all("x-forwarded-for").iter().next_back()?;
    let last = forwarded.to_str().ok()?.rsplit(',').next()?.trim();
    last.parse().ok().filter(|address| !is_near(*address))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn one_address_creates_only_so_many() {
        let limits = Limits::for_sessions();
        let now = Instant::now();
        let many = |from: &str, now| {
            (0..50)
                .filter(|_| limits.admits_at(Some(ip(from)), now))
                .count()
        };
        assert_eq!(many("198.51.100.7", now), 10);
        assert_eq!(many("198.51.100.8", now), 10, "another one");
        assert_eq!(many("198.51.100.7", now + Duration::from_secs(13)), 2);
        // Every address of an IPv6 network is one customer's.
        assert_eq!(many("2001:db8::1", now), 10);
        assert_eq!(many("2001:db8::2", now), 0);
    }

    #[test]
    fn everyone_together_creates_only_so_many() {
        let limits = Limits::for_sessions();
        let now = Instant::now();
        let created = (0..1000).filter(|_| limits.admits_at(None, now)).count();
        assert_eq!(created, 200);
    }

    #[test]
    fn only_a_proxy_says_for_whom_it_asks() {
        let peer = |text: &str| SocketAddr::new(ip(text), 1);
        let mut headers = HeaderMap::new();
        assert_eq!(
            client_of(peer("198.51.100.7"), &headers),
            Some(ip("198.51.100.7"))
        );
        assert_eq!(client_of(peer("10.0.0.2"), &headers), None);
        headers.insert("x-forwarded-for", "192.0.2.1, 203.0.113.9".parse().unwrap());
        assert_eq!(
            client_of(peer("198.51.100.7"), &headers),
            Some(ip("198.51.100.7"))
        );
        assert_eq!(
            client_of(peer("10.0.0.2"), &headers),
            Some(ip("203.0.113.9"))
        );
    }
}
