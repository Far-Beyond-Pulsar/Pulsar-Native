//! What the reports of [`crate::frame_stats`] and [`crate::tick_stats`] share:
//! how often they are written, and the mean and worst time of each stage.

use std::sync::OnceLock;
use std::time::Duration;

/// The report interval, when `PULSAR_FRAME_STATS` is set.
pub fn interval() -> Option<Duration> {
    static INTERVAL: OnceLock<Option<Duration>> = OnceLock::new();
    *INTERVAL.get_or_init(|| {
        let raw = std::env::var("PULSAR_FRAME_STATS").ok()?;
        let seconds = raw
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|s| *s > 0.0)
            .unwrap_or(2.0);
        Some(Duration::from_secs_f64(seconds.clamp(0.25, 60.0)))
    })
}

pub(crate) fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

#[derive(Clone, Copy, Default)]
struct Stage {
    total: Duration,
    worst: Duration,
}

/// The times of `N` stages since the last report.
pub(crate) struct StageTimes<const N: usize>([Stage; N]);

impl<const N: usize> Default for StageTimes<N> {
    fn default() -> Self {
        Self([Stage::default(); N])
    }
}

impl<const N: usize> StageTimes<N> {
    pub(crate) fn add(&mut self, stage: usize, time: Duration) {
        let stage = &mut self.0[stage];
        stage.total += time;
        stage.worst = stage.worst.max(time);
    }

    /// ` name=mean/worst` for each stage, in ms, over `rounds` rounds.
    pub(crate) fn report(&self, names: &[&str; N], rounds: u32) -> String {
        let pairs = names.iter().zip(&self.0).map(|(name, stage)| {
            let mean = ms(stage.total) / f64::from(rounds.max(1));
            format!(" {name}={mean:.2}/{:.2}", ms(stage.worst))
        });
        pairs.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stage_reports_its_mean_and_its_worst() {
        let mut times = StageTimes::<2>::default();
        for time in [1, 1, 10] {
            times.add(0, Duration::from_millis(time));
        }
        assert_eq!(times.report(&["a", "b"], 3), " a=4.00/10.00 b=0.00/0.00");
    }
}
