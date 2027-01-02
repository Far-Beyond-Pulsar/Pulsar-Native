//! Names that are safe to make a file or folder of on every system.

/// Whether `name` is a device to Windows, whatever its extension.
pub fn is_windows_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.ends_with(|c: char| c.is_ascii_digit())
        }
    }
}

/// Whether `name` is one plain path component: not a way out of a folder, and
/// not a name Windows would read as something else.
pub fn is_safe_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || "/\\:<>\"|?*".contains(c))
        && !is_windows_device_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_are_safe() {
        for name in ["rust-analyzer", "a.tar.gz", "..a", "com", "console"] {
            assert!(is_safe_component(name), "{name}");
        }
        for name in [
            "", ".", "..", "a/b", "a\\b", "c:", "x.", "x ", "nul", "NUL.txt", "com1", "lpt9.exe",
            "a\nb",
        ] {
            assert!(!is_safe_component(name), "{name:?}");
        }
    }
}
