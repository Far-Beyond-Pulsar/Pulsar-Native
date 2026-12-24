//! How much a player may say.

/// How often a player may say something: so many a second, and as many at
/// once.
pub(super) struct Allowance {
    per_s: f64,
    left: f64,
    as_of_us: u64,
}

impl Allowance {
    pub fn new(per_s: f64, now: u64) -> Self {
        Self {
            per_s,
            left: per_s,
            as_of_us: now,
        }
    }

    /// Whether it may be said once more now.
    pub fn take(&mut self, now: u64) -> bool {
        let since = now.saturating_sub(std::mem::replace(&mut self.as_of_us, now));
        self.left = (self.left + since as f64 * 1e-6 * self.per_s).min(self.per_s);
        let may = self.left >= 1.0;
        if may {
            self.left -= 1.0;
        }
        may
    }
}
