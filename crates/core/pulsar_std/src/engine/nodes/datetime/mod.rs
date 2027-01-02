//! # Date and Time Module
//!
//! Date and time manipulation nodes for the Pulsar visual programming system.
//!
//! This module provides nodes for:
//! - Getting current date/time, by the player's clock and time zone
//! - Date/time formatting
//! - Date/time arithmetic
//! - Duration calculations

use jiff::{tz::TimeZone, Timestamp, ZonedDateTime};

use crate::blueprint;

// =============================================================================
// Current Date/Time Operations
// =============================================================================

/// Get the current timestamp in seconds since Unix epoch.
///
/// # Returns
/// The current Unix timestamp (seconds since January 1, 1970)
///
/// # DateTime Unix Timestamp
/// Returns the current Unix timestamp in seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn unix_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Get the current timestamp in milliseconds since Unix epoch.
///
/// # Returns
/// The current Unix timestamp in milliseconds
///
/// # DateTime Unix Timestamp Ms
/// Returns the current Unix timestamp in milliseconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn unix_timestamp_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Get the current year.
///
/// # Returns
/// The current year (e.g., 2024)
///
/// # DateTime Current Year
/// Returns the current year in the player's time zone.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn current_year() -> i64 {
    i64::from(ZonedDateTime::now().year())
}

/// Get the current month (1-12).
///
/// # Returns
/// The current month number (1 = January, 12 = December)
///
/// # DateTime Current Month
/// Returns the current month in the player's time zone (1-12).
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn current_month() -> i64 {
    i64::from(ZonedDateTime::now().month())
}

/// Get the current day of month (1-31).
///
/// # Returns
/// The current day of the month
///
/// # DateTime Current Day
/// Returns the current day of the month in the player's time zone (1-31).
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn current_day() -> i64 {
    i64::from(ZonedDateTime::now().day())
}

/// Get the current hour (0-23).
///
/// # Returns
/// The current hour in 24-hour format
///
/// # DateTime Current Hour
/// Returns the current hour in the player's time zone (0-23).
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn current_hour() -> i64 {
    i64::from(ZonedDateTime::now().hour())
}

/// Get the current minute (0-59).
///
/// # Returns
/// The current minute
///
/// # DateTime Current Minute
/// Returns the current minute (0-59).
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn current_minute() -> i64 {
    i64::from(ZonedDateTime::now().minute())
}

/// Get the current second (0-59).
///
/// # Returns
/// The current second
///
/// # DateTime Current Second
/// Returns the current second (0-59).
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn current_second() -> i64 {
    i64::from(ZonedDateTime::now().second())
}

// =============================================================================
// Duration Operations
// =============================================================================

/// Convert seconds to milliseconds.
///
/// # Inputs
/// - `seconds`: Number of seconds
///
/// # Returns
/// The equivalent in milliseconds
///
/// # DateTime Seconds to Ms
/// Converts seconds to milliseconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn seconds_to_ms(seconds: i64) -> i64 {
    seconds * 1000
}

/// Convert milliseconds to seconds.
///
/// # Inputs
/// - `ms`: Number of milliseconds
///
/// # Returns
/// The equivalent in seconds
///
/// # DateTime Ms to Seconds
/// Converts milliseconds to seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn ms_to_seconds(ms: i64) -> i64 {
    ms / 1000
}

/// Convert minutes to seconds.
///
/// # Inputs
/// - `minutes`: Number of minutes
///
/// # Returns
/// The equivalent in seconds
///
/// # DateTime Minutes to Seconds
/// Converts minutes to seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn minutes_to_seconds(minutes: i64) -> i64 {
    minutes * 60
}

/// Convert hours to seconds.
///
/// # Inputs
/// - `hours`: Number of hours
///
/// # Returns
/// The equivalent in seconds
///
/// # DateTime Hours to Seconds
/// Converts hours to seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn hours_to_seconds(hours: i64) -> i64 {
    hours * 3600
}

/// Convert days to seconds.
///
/// # Inputs
/// - `days`: Number of days
///
/// # Returns
/// The equivalent in seconds
///
/// # DateTime Days to Seconds
/// Converts days to seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn days_to_seconds(days: i64) -> i64 {
    days * 86400
}

// =============================================================================
// Date/Time Arithmetic
// =============================================================================

/// Add seconds to a Unix timestamp.
///
/// # Inputs
/// - `timestamp`: The original timestamp
/// - `seconds`: Seconds to add
///
/// # Returns
/// The new timestamp
///
/// # DateTime Add Seconds
/// Adds seconds to a Unix timestamp.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn add_seconds(timestamp: i64, seconds: i64) -> i64 {
    timestamp + seconds
}

/// Subtract seconds from a Unix timestamp.
///
/// # Inputs
/// - `timestamp`: The original timestamp
/// - `seconds`: Seconds to subtract
///
/// # Returns
/// The new timestamp
///
/// # DateTime Subtract Seconds
/// Subtracts seconds from a Unix timestamp.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn subtract_seconds(timestamp: i64, seconds: i64) -> i64 {
    timestamp - seconds
}

/// Calculate the difference between two timestamps.
///
/// # Inputs
/// - `timestamp1`: First timestamp
/// - `timestamp2`: Second timestamp
///
/// # Returns
/// The difference in seconds
///
/// # DateTime Difference
/// Calculates the difference between two timestamps in seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn timestamp_difference(timestamp1: i64, timestamp2: i64) -> i64 {
    (timestamp1 - timestamp2).abs()
}

// =============================================================================
// Date/Time Comparison
// =============================================================================

/// Check if a timestamp is in the past.
///
/// # Inputs
/// - `timestamp`: The timestamp to check
///
/// # Returns
/// True if the timestamp is in the past
///
/// # DateTime Is Past
/// Checks if a timestamp is in the past.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn is_past(timestamp: i64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    timestamp < now
}

/// Check if a timestamp is in the future.
///
/// # Inputs
/// - `timestamp`: The timestamp to check
///
/// # Returns
/// True if the timestamp is in the future
///
/// # DateTime Is Future
/// Checks if a timestamp is in the future.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn is_future(timestamp: i64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    timestamp > now
}

/// Check if a timestamp is within a range.
///
/// # Inputs
/// - `timestamp`: The timestamp to check
/// - `start`: Start of range
/// - `end`: End of range
///
/// # Returns
/// True if timestamp is within the range (inclusive)
///
/// # DateTime Is In Range
/// Checks if a timestamp is within a specified range.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn is_in_range(timestamp: i64, start: i64, end: i64) -> bool {
    timestamp >= start && timestamp <= end
}

// =============================================================================
// Formatting and Parsing
// =============================================================================

/// Format a timestamp as ISO 8601 text in UTC.
///
/// # Inputs
/// - `timestamp`: The Unix timestamp
///
/// # Returns
/// The date and time in UTC, such as `2026-12-31T14:05:09Z`; empty for a time
/// too far away to have a date
///
/// # DateTime Format ISO
/// Formats a timestamp as ISO 8601 text in UTC, such as 2026-12-31T14:05:09Z.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn format_iso(timestamp: i64) -> String {
    written(timestamp, TimeZone::UTC, "-%m-%dT%H:%M:%SZ")
}

/// Format a timestamp as a date and time for the player to read.
///
/// # Inputs
/// - `timestamp`: The Unix timestamp
///
/// # Returns
/// The date and time in the player's time zone, such as `2026-12-31 14:05`;
/// empty for a time too far away to have a date
///
/// # DateTime Format Human
/// Formats a timestamp as a date and time in the player's time zone, such as 2026-12-31 14:05.
#[blueprint(type: crate::NodeTypes::pure, category: "DateTime", color: "#3498DB")]
pub fn format_human(timestamp: i64) -> String {
    written(timestamp, TimeZone::system(), "-%m-%d %H:%M")
}

/// The year of `timestamp` in `zone` and then `rest` of it; empty beyond the
/// years -262143 to 262142.
fn written(timestamp: i64, zone: TimeZone, rest: &str) -> String {
    // `jiff` ends at the year 9999 and these nodes do not. The calendar repeats
    // every 400 years, so a time beyond it is the same date some cycles away,
    // near the year 4000 (the zone's present rules) or 0 (its first offset).
    const CYCLE: i64 = 146_097 * 86_400;
    let (time, cycles) = match Timestamp::from_second(timestamp) {
        Ok(time) => (Some(time), 0),
        Err(_) => {
            let near = 5 * timestamp.signum();
            (
                Timestamp::from_second(timestamp.rem_euclid(CYCLE) + near * CYCLE).ok(),
                timestamp.div_euclid(CYCLE) - near,
            )
        }
    };
    let Some(time) = time else {
        return String::new();
    };
    let time = time.to_zoned_datetime(zone);
    let year = i64::from(time.year()) + cycles * 400;
    match year {
        0..=9999 => format!("{year:04}{}", time.strftime(rest)),
        -262_143..=262_142 => format!("{year:+05}{}", time.strftime(rest)),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_is_written_as_its_date() {
        assert_eq!(format_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso(951_827_696), "2000-02-29T12:34:56Z");
        // Past the year 9999, as `chrono` wrote them.
        assert_eq!(format_iso(253_402_300_800), "+10000-01-01T00:00:00Z");
        assert_eq!(format_iso(1_798_000_000_000), "+58946-05-09T04:26:40Z");
        assert_eq!(format_iso(-62_198_755_200), "-0001-01-01T00:00:00Z");
        assert_eq!(format_iso(i64::MAX), "");
        assert_eq!(format_human(i64::MIN), "");
    }

    /// The parts and the text are of one clock, in one time zone.
    #[test]
    fn the_current_date_is_today() {
        // Again when a minute ended in between.
        for _ in 0..3 {
            let before = format_human(unix_timestamp());
            let parts = format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                current_year(),
                current_month(),
                current_day(),
                current_hour(),
                current_minute(),
            );
            if before == format_human(unix_timestamp()) {
                assert_eq!(parts, before);
                assert!(current_year() >= 2026 && (0..60).contains(&current_second()));
                return;
            }
        }
        panic!("three minutes ended in a row");
    }
}
