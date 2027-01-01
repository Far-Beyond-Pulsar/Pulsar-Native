//! Byte counts and fractions as the map shows them.

pub use ui_common::format::bytes;

pub fn percent(fraction: f64) -> String {
    format!("{:.0}%", fraction * 100.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn fractions_read_as_people_write_them() {
        assert_eq!(super::percent(0.256), "26%");
    }
}
