//! Deterministic simulated network shared by the game-level tests.
#![allow(dead_code)]

use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// One direction of a link that loses, duplicates, delays and reorders.
pub struct Link {
    q: BinaryHeap<Reverse<(u64, u64, Vec<u8>)>>,
    rng: Rng,
    pub loss: f64,
    pub dup: f64,
    pub latency: u64,
    pub jitter: u64,
    n: u64,
    pub sent_bytes: u64,
    pub sent: u64,
    /// `(time, bytes)` of every send, to check budgets over windows.
    pub log: Vec<(u64, usize)>,
}

impl Link {
    pub fn new(seed: u64, loss: f64, dup: f64, latency: u64, jitter: u64) -> Self {
        Link {
            q: BinaryHeap::new(),
            rng: Rng(seed | 1),
            loss,
            dup,
            latency,
            jitter,
            n: 0,
            sent_bytes: 0,
            sent: 0,
            log: Vec::new(),
        }
    }
    pub fn send(&mut self, now: u64, bytes: &[u8]) {
        self.sent_bytes += bytes.len() as u64;
        self.sent += 1;
        self.log.push((now, bytes.len()));
        if self.rng.unit() < self.loss {
            return;
        }
        let copies = if self.rng.unit() < self.dup { 2 } else { 1 };
        for _ in 0..copies {
            let at = now + self.latency + (self.rng.unit() * self.jitter as f64) as u64;
            self.n += 1;
            self.q.push(Reverse((at, self.n, bytes.to_vec())));
        }
    }
    pub fn recv(&mut self, now: u64, mut f: impl FnMut(&[u8])) {
        while let Some(Reverse((at, _, _))) = self.q.peek() {
            if *at > now {
                break;
            }
            let Reverse((_, _, b)) = self.q.pop().expect("peeked");
            f(&b);
        }
    }
    /// Most bytes sent inside any window of `w` microseconds.
    pub fn max_window_bytes(&self, w: u64) -> u64 {
        let mut best = 0u64;
        let mut sum = 0u64;
        let mut lo = 0;
        for hi in 0..self.log.len() {
            sum += self.log[hi].1 as u64;
            while self.log[hi].0 - self.log[lo].0 >= w {
                sum -= self.log[lo].1 as u64;
                lo += 1;
            }
            best = best.max(sum);
        }
        best
    }
}
