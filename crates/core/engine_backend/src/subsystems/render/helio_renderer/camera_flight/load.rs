//! What other programs took of the machine while a path was flown. A flight's
//! times are only comparable when they had it to themselves, and nothing in a
//! frame's own times says they did not.
//!
//! The system is asked twice, as the path starts and as it ends, and each
//! answer covers the time since the one before. Only the processor is looked
//! at: no platform says portably how busy another program keeps the graphics
//! card.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// The processor, and this program's use of it, since the last look.
pub(super) struct LoadMeter {
    system: System,
    own: Pid,
}

impl LoadMeter {
    /// Start counting. `None` where the system does not say.
    pub(super) fn start() -> Option<Self> {
        if !sysinfo::IS_SUPPORTED_SYSTEM {
            return None;
        }
        let mut meter = Self {
            system: System::new(),
            own: sysinfo::get_current_pid().ok()?,
        };
        meter.refresh();
        Some(meter)
    }

    /// The share of the whole processor that other programs used since
    /// [`Self::start`], from 0 to 1.
    pub(super) fn others(mut self) -> Option<f32> {
        self.refresh();
        let own = self.system.process(self.own)?.cpu_usage();
        let processors = self.system.cpus().len();
        (processors > 0).then(|| others_share(self.system.global_cpu_usage(), own, processors))
    }

    fn refresh(&mut self) {
        self.system.refresh_cpu_usage();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.own]),
            false,
            ProcessRefreshKind::nothing().with_cpu(),
        );
    }
}

/// `machine` is a percentage of all processors, `own` of one of them.
fn others_share(machine: f32, own: f32, processors: usize) -> f32 {
    ((machine - own / processors as f32) / 100.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_programs_use_is_not_anothers() {
        // Half of eight processors busy, three of them with this program.
        assert_eq!(others_share(50.0, 300.0, 8), 0.125);
        // The two counts are not taken at one instant.
        assert_eq!(others_share(10.0, 200.0, 8), 0.0);
    }
}
