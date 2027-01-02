//! Times and amounts as the cluster's page prints them.

use super::model::SECOND;

/// A duration: "4.2 s", "37 s", "3 min 5 s", "2 h 10 min".
pub fn dur(ns: u64) -> String {
    let s = ns as f64 / SECOND as f64;
    let whole = ns / SECOND;
    if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{s:.0} s")
    } else if s < 3600.0 {
        format!("{} min {} s", whole / 60, whole % 60)
    } else {
        format!("{} h {} min", whole / 3600, whole % 3600 / 60)
    }
}

/// A time before now: "now", "-30 s", "-5 min".
pub fn ago(ns: u64) -> String {
    let seconds = (ns + SECOND / 2) / SECOND;
    match (seconds / 60, seconds % 60) {
        (0, 0) => "now".to_owned(),
        (0, s) => format!("-{s} s"),
        (m, 0) => format!("-{m} min"),
        (m, s) => format!("-{m} min {s} s"),
    }
}

/// The time of day at `ns` since the Unix epoch, where this machine is.
pub fn clock(ns: u64) -> String {
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(ns);
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%H:%M:%S")
        .to_string()
}

pub fn bytes(b: u64) -> String {
    let of = |power: u32| b as f64 / f64::from(1_u32 << 10).powi(power as i32);
    if b >= 1 << 40 {
        format!("{:.1} TB", of(4))
    } else if b >= 1 << 30 {
        format!("{:.1} GB", of(3))
    } else if b >= 1 << 20 {
        format!("{:.0} MB", of(2))
    } else {
        format!("{:.0} KB", of(1))
    }
}

pub fn rate(b: u64) -> String {
    format!("{}/s", bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_amounts_are_said_as_on_the_page() {
        assert_eq!(dur(4_240_000_000), "4.2 s");
        assert_eq!(dur(37 * SECOND), "37 s");
        assert_eq!(dur(185 * SECOND), "3 min 5 s");
        assert_eq!(dur(7_860 * SECOND), "2 h 11 min");
        assert_eq!(ago(SECOND / 3), "now");
        assert_eq!(ago(90 * SECOND), "-1 min 30 s");
        assert_eq!(bytes(3 << 30), "3.0 GB");
        assert_eq!(rate(2048), "2 KB/s");
    }
}
