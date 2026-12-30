//! The versions of a level file this engine reads.
//!
//! `"<major>.<minor>"`, in the level's `version`. Any change to what a level
//! holds that an older engine would lose or misread raises it, and an older
//! file is migrated while it is read
//! (`docs/public/docs/engine-dev/scene-data/file-formats.md`).

/// The highest minor version read of each major one: 1 is the flat legacy
/// format, 2 is one file of objects (2.3 as assembled from a file per object,
/// whose header is 3.0 and never reaches a reader of levels).
const NEWEST: [(u32, u32); 2] = [(1, u32::MAX), (2, 3)];

/// Whether a level of `version` can be read: an error says why not.
pub fn check_level_version(version: &str) -> Result<(), String> {
    let mut parts = version.trim().split('.');
    let number = |part: Option<&str>| part.map_or(Some(0), |it| it.parse::<u32>().ok());
    let (Some(major), Some(minor)) = (number(parts.next()), number(parts.next())) else {
        return Err(format!("'{version}' is not a level version"));
    };
    match NEWEST.iter().find(|(known, _)| *known == major) {
        Some((_, newest)) if minor <= *newest => Ok(()),
        None if major == 0 => Err(format!("'{version}' is not a level version")),
        _ => Err(format!(
            "it was saved by a newer Pulsar (level version {version}). \
             Open the project with that version."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_levels_are_read_and_newer_ones_are_not() {
        for version in ["1", "1.0", "1.7", "2.0", "2.1", "2.2", "2.3"] {
            assert!(check_level_version(version).is_ok(), "{version}");
        }
        for version in ["2.4", "3.0", "9.9"] {
            let error = check_level_version(version).unwrap_err();
            assert!(error.contains("newer"), "{version}: {error}");
        }
        for version in ["", "0.9", "two"] {
            assert!(check_level_version(version).is_err(), "{version}");
        }
    }
}
