use std::collections::VecDeque;

use super::*;
use crate::udp::tests::Rng;

/// A bottleneck in made-up time: a queue that empties at a rate, with a delay
/// on both sides of it.
struct Way {
    bytes_per_s: f64,
    /// Longest queue, in seconds.
    room_s: f64,
    /// There and back, when the queue is empty.
    trip_us: u64,
    /// Lost whatever is sent, in percent.
    noise: u64,
    /// What others send through it.
    others: f64,
    /// Bytes of each datagram of the game.
    datagram: usize,
    free_us: f64,
    rng: Rng,
}

impl Way {
    fn new(bytes_per_s: f64, trip_ms: u64) -> Self {
        Self {
            bytes_per_s,
            room_s: 0.4,
            trip_us: trip_ms * 1000,
            noise: 0,
            others: 0.0,
            datagram: 1200,
            free_us: 0.0,
            rng: Rng(99),
        }
    }

    /// When the answer to a datagram sent now is back; `None`: it is lost.
    fn pass(&mut self, bytes: usize, now_us: u64) -> Option<u64> {
        let now = now_us as f64;
        let room = self.bytes_per_s - self.others;
        self.free_us = self.free_us.max(now);
        if self.free_us - now > self.room_s * 1e6 || self.rng.pct(self.noise) {
            return None;
        }
        self.free_us += bytes as f64 * 1e6 / room;
        Some(self.free_us as u64 + self.trip_us)
    }
}

/// What a run came to in its last half.
struct Outcome {
    /// Bytes a second that arrived.
    arrived: f64,
    /// The queue, in ms: the average, and the longest.
    queue: f64,
    longest: f64,
    lost: f64,
    /// The lowest rate that was allowed.
    slowest: f64,
}

/// Send `wanted` bytes a second for `seconds`, 30 times a second.
fn run(way: &mut Way, rate: &mut Congestion, wanted: f64, seconds: u64) -> Outcome {
    let mut back: VecDeque<(u64, u64, Option<usize>)> = VecDeque::new();
    let start = rate.filled_us;
    let half = start + seconds * 500_000;
    let (mut owed, mut slowest) = (0.0, f64::INFINITY);
    let bytes = way.datagram;
    let size = bytes as f64;
    let (mut arrived, mut lost, mut sent, mut queue, mut longest) = (0, 0, 0u32, 0.0, 0.0f64);
    for step in 1..=seconds * 1000 {
        let now = start + step * 1000;
        slowest = slowest.min(rate.rate());
        while let Some((_, sent_us, bytes)) = back.pop_front_if(|(at, ..)| *at <= now) {
            match bytes {
                Some(bytes) => {
                    rate.arrived(bytes);
                    rate.trip(now - sent_us);
                }
                None => rate.lost(),
            }
            rate.decide(now, way.trip_us);
        }
        if step % 33 != 0 {
            continue;
        }
        owed = (owed + wanted * 0.033).min((wanted * 0.1).max(size));
        let mut may = rate.allowance(now) as f64;
        while owed >= size && may >= size {
            owed -= size;
            may -= size;
            rate.spend(bytes);
            let answer = way.pass(bytes, now);
            let bytes = answer.map(|_| bytes);
            // A loss shows when the next ones are back.
            let at = answer.unwrap_or(now + way.trip_us + 50_000);
            let place = back.partition_point(|(other, ..)| *other <= at);
            back.insert(place, (at, now, bytes));
            if now >= half {
                let waits = (way.free_us - now as f64) / 1000.0;
                sent += 1;
                arrived += bytes.unwrap_or(0);
                lost += u32::from(bytes.is_none());
                queue += waits;
                longest = longest.max(waits);
            }
        }
        if owed >= size {
            rate.held_back();
        }
    }
    Outcome {
        arrived: arrived as f64 / (seconds as f64 / 2.0),
        queue: queue / f64::from(sent.max(1)),
        longest,
        lost: f64::from(lost) / f64::from(sent.max(1)),
        slowest,
    }
}

#[test]
fn a_narrow_way_is_used_and_not_filled() {
    for (width, trip) in [
        (6_000.0, 90),
        (12_000.0, 90),
        (30_000.0, 40),
        (60_000.0, 100),
        (200_000.0, 20),
    ] {
        let mut way = Way::new(width, trip);
        let mut rate = Congestion::new(0);
        let end = run(&mut way, &mut rate, 1e6, 60);
        assert!(end.arrived > 0.75 * width, "{} of {width}", end.arrived);
        // One datagram takes this long by itself.
        let one = 1200.0 / width * 1000.0;
        assert!(
            end.queue < 50.0 + one,
            "{} ms of queue at {width}",
            end.queue
        );
        assert!(
            end.longest < 200.0 + 2.0 * one,
            "{} ms once at {width}",
            end.longest
        );
        assert!(end.lost < 0.01, "{} lost at {width}", end.lost);
    }
}

#[test]
fn loss_that_does_not_depend_on_the_rate_costs_nothing() {
    for noise in [5, 20] {
        let mut way = Way::new(1e9, 100);
        way.noise = noise;
        let mut rate = Congestion::new(0);
        let end = run(&mut way, &mut rate, 64_000.0, 60);
        let kept = 64_000.0 * (1.0 - noise as f64 / 100.0);
        assert!(end.arrived > 0.9 * kept, "{} at {noise}%", end.arrived);
    }
}

#[test]
fn a_policer_without_a_queue_is_found() {
    let mut way = Way::new(50_000.0, 40);
    way.room_s = 0.01;
    let mut rate = Congestion::new(0);
    let end = run(&mut way, &mut rate, 1e6, 60);
    assert!(end.arrived > 0.6 * 50_000.0, "{}", end.arrived);
    assert!(end.lost < 0.1, "{} lost", end.lost);
}

#[test]
fn room_that_comes_and_goes_is_followed() {
    let mut way = Way::new(300_000.0, 50);
    let mut rate = Congestion::new(0);
    run(&mut way, &mut rate, 1e6, 20);
    way.others = 260_000.0;
    let squeezed = run(&mut way, &mut rate, 1e6, 20);
    assert!(squeezed.arrived < 42_000.0 && squeezed.arrived > 25_000.0);
    assert!(squeezed.queue < 80.0, "{} ms", squeezed.queue);
    way.others = 0.0;
    let again = run(&mut way, &mut rate, 1e6, 60);
    assert!(again.arrived > 200_000.0, "{}", again.arrived);
}

#[test]
fn a_queue_of_somebody_else_does_not_starve_the_game() {
    let mut way = Way::new(300_000.0, 50);
    let mut rate = Congestion::new(0);
    run(&mut way, &mut rate, 30_000.0, 20);
    // A download keeps 150 ms of queue, whatever this one sends.
    way.trip_us += 150_000;
    let end = run(&mut way, &mut rate, 30_000.0, 20);
    assert!(end.arrived > 28_000.0, "{}", end.arrived);
}

#[test]
fn an_outage_is_over_when_it_is_over() {
    let mut way = Way::new(200_000.0, 50);
    let mut rate = Congestion::new(0);
    run(&mut way, &mut rate, 60_000.0, 20);
    way.noise = 100;
    run(&mut way, &mut rate, 60_000.0, 4);
    way.noise = 0;
    // The first half of it may be bad.
    let end = run(&mut way, &mut rate, 60_000.0, 8);
    assert!(end.arrived > 50_000.0, "{}", end.arrived);
}

#[test]
fn a_quiet_game_keeps_its_rate() {
    let mut way = Way::new(1e6, 40);
    let mut rate = Congestion::new(0);
    run(&mut way, &mut rate, 14_000.0, 30);
    assert_eq!(rate.rate(), START);
}

#[test]
fn chance_does_not_starve_a_small_game() {
    // A few objects: 60 datagrams of 100 bytes a second for five minutes, and
    // one in ten is not answered.
    let slowest = |seed: u64| {
        let mut way = Way::new(1e6, 200);
        way.noise = 10;
        way.datagram = 100;
        way.rng = Rng(seed * 7919 + 1);
        let mut rate = Congestion::new(0);
        run(&mut way, &mut rate, 6_000.0, 300).slowest
    };
    let starved = (0..100).filter(|seed| slowest(*seed) < 12_000.0).count();
    assert!(starved <= 2, "{starved} of 100");
}

#[test]
fn a_loss_that_passes_does_not_starve_a_small_game() {
    // Two rounds lose much by chance, over a way whose trips are 16 ms longer
    // than the shortest of late. That is no queue, and the game sends a
    // fraction of what it may, so no cut can make either of them go away.
    let mut way = Way::new(1e6, 200);
    way.datagram = 100;
    way.noise = 5;
    let mut rate = Congestion::new(0);
    run(&mut way, &mut rate, 6_000.0, 5);
    way.trip_us += 16_000;
    way.noise = 40;
    run(&mut way, &mut rate, 6_000.0, 1);
    way.noise = 5;
    let end = run(&mut way, &mut rate, 6_000.0, 8);
    assert!(end.slowest >= 12_000.0, "{}", end.slowest);
    assert_eq!(rate.rate(), START);
}

#[test]
fn a_single_loss_is_no_outage() {
    let mut rate = Congestion::new(0);
    rate.lost();
    rate.decide(2_000_000, 100_000);
    assert_eq!(rate.rate(), START);
}
