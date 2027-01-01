//! How fast a connection may send: as fast as its owner likes, until the way
//! there is full.
//!
//! What a game sends is small and has to be early, so the controller watches
//! the queue on the way (the round trip above the shortest of late) and gives
//! way before the queue is felt. Loss is the other sign, for ways that have no
//! queue. Neither says whose fault it is: a radio link loses datagrams
//! whatever is sent, and somebody's download fills the same queue. So a cut is
//! a question: what does not get better when less is sent is how the way is,
//! and the rate goes back to what it was.
//!
//! One decision is made each round, which is a round trip or a little more:
//!
//! | The round shows | The rate becomes |
//! |---|---|
//! | a queue, or for two rounds more loss than is usual there | less than what arrived, until that is over |
//! | the same after five rounds of that | what it was before, and this is usual there now |
//! | all the rate was used, and neither | larger: half more at first, 5% more once there was a limit |
//! | less was used | as it was |

/// The rate before anything is known: ten datagrams in a tenth of a second.
const START: f64 = 120_000.0;
/// Never less, so that a game goes on, however slowly.
const LEAST: f64 = 4_000.0;
/// Never more: no player needs it, and one alone cannot fill the server's own
/// line.
const MOST: f64 = 8_000_000.0;
/// Shortest round.
const ROUND_US: u64 = 100_000;
/// A round with fewer datagrams than this goes on, to [`LONGEST_US`] at most.
const ENOUGH: u32 = 20;
const LONGEST_US: u64 = 1_000_000;
/// How long a round counts as "of late".
const MEMORY_US: u64 = 10_000_000;
/// A queue this long is one, or a quarter of the shortest round trip where
/// that is more.
const QUEUE_US: u64 = 30_000;
/// Loss above what is usual, before it counts.
const LOSS: f64 = 0.05;
/// What is usual is learned from about so many datagrams.
const USUAL: f64 = 200.0;
/// Loss that is never taken for usual.
const HOPELESS: f64 = 0.5;
/// Loss that means there is no way at all for a moment: sending less does not
/// help, and the rate is wanted again soon.
const OUTAGE: f64 = 0.95;
/// Of so many datagrams at least: the first one may be lost by chance.
const TELLING: u32 = 5;
/// After so many raises in a row the way takes much more than it did.
const CALM: u32 = 10;
/// Rounds until it shows whether a cut helped.
const PATIENCE: u8 = 5;
/// How much may be saved up while nothing is sent: so many seconds of the
/// rate, and a few datagrams at least.
const SAVED_S: f64 = 0.1;
const SAVED: f64 = 2_500.0;

/// The smallest value of the last [`MEMORY_US`], in ten steps of time.
#[derive(Clone, Copy, Debug)]
struct Least {
    steps: [f64; 10],
    at: u64,
}

impl Least {
    const STEP_US: u64 = MEMORY_US / 10;

    fn new() -> Self {
        Self {
            steps: [f64::INFINITY; 10],
            at: 0,
        }
    }

    fn see(&mut self, value: f64, now_us: u64) {
        let step = now_us / Self::STEP_US;
        for passed in (self.at + 1..=step).take(10) {
            self.steps[(passed % 10) as usize] = f64::INFINITY;
        }
        self.at = step;
        let slot = &mut self.steps[(step % 10) as usize];
        *slot = slot.min(value);
    }

    /// Forget them all.
    fn forget(&mut self) {
        self.steps = [f64::INFINITY; 10];
    }

    /// Infinite when there was none.
    fn get(&self) -> f64 {
        self.steps.iter().copied().fold(f64::INFINITY, f64::min)
    }
}

/// What came back since the last decision.
#[derive(Clone, Copy, Debug)]
struct Round {
    since_us: u64,
    arrived: u32,
    arrived_bytes: u64,
    lost: u32,
    /// Shortest round trip.
    trip_us: f64,
    /// The owner had more to send than it might.
    held_back: bool,
}

impl Round {
    fn new(since_us: u64) -> Self {
        Self {
            since_us,
            arrived: 0,
            arrived_bytes: 0,
            lost: 0,
            trip_us: f64::INFINITY,
            held_back: false,
        }
    }
}

/// Less is sent to see whether a queue or a loss is this connection's making.
#[derive(Clone, Copy, Debug)]
struct Cut {
    /// The rate before.
    before: f64,
    /// The queue then, in microseconds; `None`: it was for loss alone.
    queue: Option<f64>,
    /// Nothing arrived.
    outage: bool,
    /// Whether less is sent now than arrived then: only that says anything.
    less: bool,
    /// The owner had more to send than it might, then or since.
    held_back: bool,
    /// Rounds since.
    rounds: u8,
    known: u32,
    lost: u32,
}

#[derive(Clone, Copy, Debug)]
enum Mood {
    /// No limit was met yet.
    Searching,
    Cut(Cut),
    Steady,
}

/// What a round showed.
#[derive(Clone, Copy, Debug)]
struct Seen {
    trip_us: f64,
    /// Microseconds that datagrams waited on the way, and how much is one.
    queue: f64,
    much: f64,
    /// Whether more was lost than is usual.
    losing: bool,
    outage: bool,
    /// Bytes a second.
    arrived: f64,
    known: u32,
    lost: u32,
    held_back: bool,
}

/// The sending rate of one connection, and how much of it is left to use.
#[derive(Clone, Debug)]
pub(super) struct Congestion {
    /// Bytes a second.
    rate: f64,
    /// Bytes that may be sent now. Negative: more was sent than might.
    left: f64,
    filled_us: u64,
    mood: Mood,
    round: Round,
    trips: Least,
    /// The share that is lost whatever is sent.
    usual_loss: f64,
    /// The last round lost more than is usual. One such round may be chance,
    /// and a game that sends little feels a cut for seconds.
    suspect: bool,
    /// How many decisions in a row raised the rate.
    raised: u32,
    /// The rate at which the way was full, last time.
    limit: f64,
}

impl Congestion {
    pub fn new(now_us: u64) -> Self {
        Self {
            rate: START,
            left: START * SAVED_S,
            filled_us: now_us,
            mood: Mood::Searching,
            round: Round::new(now_us),
            trips: Least::new(),
            usual_loss: 0.0,
            suspect: false,
            raised: 0,
            limit: START,
        }
    }

    /// Bytes a second.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// The most that may be saved up.
    fn saved(&self) -> f64 {
        (self.rate * SAVED_S).max(SAVED)
    }

    /// How many bytes may be sent now.
    pub fn allowance(&mut self, now_us: u64) -> usize {
        let passed = now_us.saturating_sub(self.filled_us) as f64 / 1e6;
        self.filled_us = self.filled_us.max(now_us);
        self.left = (self.left + passed * self.rate).min(self.saved());
        self.left.max(0.0) as usize
    }

    /// `bytes` were sent. What may not wait is sent all the same, and paid for
    /// by what comes after.
    pub fn spend(&mut self, bytes: usize) {
        self.left = (self.left - bytes as f64).max(-self.saved());
    }

    /// There was more to send than [`Self::allowance`].
    pub fn held_back(&mut self) {
        self.round.held_back = true;
    }

    /// A datagram of `bytes` arrived.
    pub fn arrived(&mut self, bytes: usize) {
        self.round.arrived += 1;
        self.round.arrived_bytes += bytes as u64;
    }

    pub fn lost(&mut self) {
        self.round.lost += 1;
    }

    /// A datagram went there and back in this time.
    pub fn trip(&mut self, trip_us: u64) {
        self.round.trip_us = self.round.trip_us.min(trip_us as f64);
    }

    /// Make this round's decision, if it is over. Call when something came
    /// back. `trip_us` is how long a round trip takes on average.
    pub fn decide(&mut self, now_us: u64, trip_us: u64) {
        let lasted = now_us.saturating_sub(self.round.since_us);
        let known = self.round.arrived + self.round.lost;
        let enough = known >= ENOUGH || lasted >= LONGEST_US;
        if lasted < trip_us.max(ROUND_US) || !enough || known == 0 {
            return;
        }
        let round = std::mem::replace(&mut self.round, Round::new(now_us));
        let seen = self.judge(&round, now_us, lasted);
        let before = self.rate;
        #[cfg(test)]
        println!(
            "{:.2}s {:?} rate {:.0} usual {:.2} {:?}",
            now_us as f64 / 1e6,
            self.mood,
            self.rate,
            self.usual_loss,
            seen
        );
        let again = std::mem::replace(&mut self.suspect, seen.losing);
        let losing = seen.outage || (seen.losing && again);
        self.mood = match self.mood {
            Mood::Cut(cut) => self.after_cut(cut, seen, now_us),
            _ if seen.queue > seen.much || losing => self.cut(before, seen),
            mood => {
                if !seen.losing && seen.held_back && seen.queue < seen.much / 2.0 {
                    self.rate *= match mood {
                        Mood::Searching => 1.5,
                        _ if self.rate < self.limit * 0.8 || self.raised >= CALM => 1.25,
                        _ => 1.05,
                    };
                }
                mood
            }
        };
        self.rate = self.rate.clamp(LEAST, MOST);
        self.raised = if self.rate > before {
            self.raised + 1
        } else {
            0
        };
    }

    fn judge(&mut self, round: &Round, now_us: u64, lasted_us: u64) -> Seen {
        if round.trip_us.is_finite() {
            self.trips.see(round.trip_us, now_us);
        }
        let shortest = self.trips.get();
        let known = f64::from(round.arrived + round.lost);
        let loss = f64::from(round.lost) / known;
        // Few datagrams say little: twice the deviation, and one, are chance.
        let usual = self.usual_loss;
        let share = usual.max(LOSS);
        let chance = 2.0 * (share * (1.0 - share) / known).sqrt() + 1.0 / known;
        // While the rate goes up, more loss may be its doing.
        if loss < usual || !(self.raised > 0 || matches!(self.mood, Mood::Cut(_))) {
            self.usual_loss += (loss - usual) * (known / USUAL).min(1.0);
        }
        Seen {
            trip_us: round.trip_us,
            queue: if round.trip_us.is_finite() {
                round.trip_us - shortest
            } else {
                0.0
            },
            much: (QUEUE_US as f64).max(shortest / 4.0),
            losing: loss > usual + LOSS + chance,
            outage: loss > OUTAGE && known >= f64::from(TELLING),
            arrived: round.arrived_bytes as f64 * 1e6 / lasted_us as f64,
            known: round.arrived + round.lost,
            lost: round.lost,
            held_back: round.held_back,
        }
    }

    /// Send less than what arrives, so that a queue empties. `before`: the
    /// rate to go back to if that does not help.
    fn cut(&mut self, before: f64, seen: Seen) -> Mood {
        let queue = (seen.queue > seen.much).then_some(seen.queue);
        self.limit = if seen.held_back || queue.is_some() {
            seen.arrived
        } else {
            self.rate
        };
        let share = if seen.queue > seen.much * 4.0 {
            0.6
        } else {
            0.8
        };
        self.rate = if seen.outage {
            (self.rate * share).min(before / 8.0)
        } else {
            (self.rate.min(seen.arrived) * share).max(self.rate / 3.0)
        };
        Mood::Cut(Cut {
            before,
            queue,
            outage: seen.outage,
            less: self.rate < seen.arrived * 0.9,
            held_back: seen.held_back,
            rounds: 0,
            known: 0,
            lost: 0,
        })
    }

    fn after_cut(&mut self, mut cut: Cut, seen: Seen, now_us: u64) -> Mood {
        if cut.outage && !seen.losing {
            // Look for the limit anew, from an eighth of what it was.
            return Mood::Searching;
        }
        if cut.outage && (seen.outage || cut.rounds == 0) {
            // The round in which it ends still lost some.
            cut.rounds += u8::from(!seen.outage);
            return Mood::Cut(cut);
        }
        cut.rounds += 1;
        cut.held_back |= seen.held_back;
        if cut.rounds == 1 && seen.queue > seen.much / 4.0 {
            // What came back was sent before the cut.
            return Mood::Cut(cut);
        }
        // Still above what arrives, so nothing is less yet: cut again while what
        // the cut was for is there. A cut for loss alone is not for the few
        // milliseconds that a round trip varies by.
        let waits = cut.queue.is_some() && seen.queue > seen.much / 4.0;
        if !cut.less && (seen.losing || waits) {
            return self.cut(cut.before, seen);
        }
        cut.known += seen.known;
        cut.lost += seen.lost;
        let full = seen.queue > seen.much;
        let over = cut.rounds >= PATIENCE;
        let loss = f64::from(cut.lost) / f64::from(cut.known);
        if over && loss > HOPELESS {
            return self.cut(cut.before, seen);
        }
        let Some(queue) = cut.queue else {
            if full {
                return self.cut(cut.before, seen);
            }
            if !over {
                return Mood::Cut(cut);
            }
            if loss > self.usual_loss.min(HOPELESS) + LOSS / 2.0 {
                self.usual_loss = loss;
                self.rate = cut.before;
            }
            if !cut.less && !cut.held_back {
                // It passed, and not because less was sent.
                self.rate = cut.before;
            }
            return Mood::Steady;
        };
        if seen.queue <= seen.much / 4.0 {
            self.rate *= 1.1;
            return Mood::Steady;
        }
        if full && seen.queue > queue * 1.25 + seen.much / 4.0 {
            return self.cut(cut.before, seen);
        }
        if !over {
            return Mood::Cut(cut);
        }
        if full && seen.queue <= queue * 0.7 {
            return self.cut(cut.before, seen);
        }
        if full {
            self.trips.forget();
            self.trips.see(seen.trip_us, now_us);
            self.rate = cut.before;
        }
        Mood::Steady
    }
}

#[cfg(test)]
mod tests;
