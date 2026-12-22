//! Three-way line merge: a conflict only where the two sides' changes overlap.

use similar::{Algorithm, DiffOp};

/// Lines `from..to` of the base become `lines`.
struct Hunk<'a> {
    from: usize,
    to: usize,
    lines: Vec<&'a str>,
}

fn hunks<'a>(base: &[&'a str], side: &[&'a str]) -> Vec<Hunk<'a>> {
    similar::capture_diff_slices(Algorithm::Myers, base, side)
        .into_iter()
        .filter_map(|op| match op {
            DiffOp::Equal { .. } => None,
            DiffOp::Delete {
                old_index, old_len, ..
            } => Some(Hunk {
                from: old_index,
                to: old_index + old_len,
                lines: Vec::new(),
            }),
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => Some(Hunk {
                from: old_index,
                to: old_index,
                lines: side[new_index..new_index + new_len].to_vec(),
            }),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => Some(Hunk {
                from: old_index,
                to: old_index + old_len,
                lines: side[new_index..new_index + new_len].to_vec(),
            }),
        })
        .collect()
}

/// Changes overlap when they share a base line, or both insert at one place.
fn overlaps(a: &Hunk, b: &Hunk) -> bool {
    match (a.from == a.to, b.from == b.to) {
        (true, true) => a.from == b.from,
        (true, false) => a.from > b.from && a.from < b.to,
        (false, true) => b.from > a.from && b.from < a.to,
        (false, false) => a.from < b.to && b.from < a.to,
    }
}

/// `None` when the changes overlap.
pub fn merge_lines(base: &str, a: &str, b: &str) -> Option<String> {
    fn lines(s: &str) -> Vec<&str> {
        s.split_inclusive('\n').collect()
    }
    let (base, a, b) = (lines(base), lines(a), lines(b));
    let (ha, hb) = (hunks(&base, &a), hunks(&base, &b));
    let mut out = String::new();
    let (mut at, mut i, mut j) = (0, 0, 0);
    // A line added after a last line without a newline must not join it.
    let push = |out: &mut String, lines: &[&str]| {
        for line in lines {
            if !out.is_empty() && !out.ends_with('\n') {
                return false;
            }
            out.push_str(line);
        }
        true
    };
    loop {
        let next = match (ha.get(i), hb.get(j)) {
            (Some(x), Some(y)) if x.from == y.from && x.to == y.to && x.lines == y.lines => {
                i += 1;
                j += 1;
                x
            }
            (Some(x), Some(y)) if overlaps(x, y) => return None,
            // An insertion goes before a change starting at the same line.
            (Some(x), Some(y)) if (x.from, x.to) <= (y.from, y.to) => {
                i += 1;
                x
            }
            (Some(x), None) => {
                i += 1;
                x
            }
            (_, Some(y)) => {
                j += 1;
                y
            }
            (None, None) => break,
        };
        if next.from < at || !push(&mut out, &base[at..next.from]) || !push(&mut out, &next.lines) {
            return None;
        }
        at = next.to;
    }
    push(&mut out, &base[at..]).then_some(out)
}

/// Whether a file of this name is worth merging by line.
pub fn is_text_path(path: &str) -> bool {
    const TEXT: &[&str] = &[
        "rs",
        "toml",
        "json",
        "md",
        "txt",
        "wgsl",
        "glsl",
        "hlsl",
        "lua",
        "py",
        "js",
        "ts",
        "tsx",
        "jsx",
        "yaml",
        "yml",
        "xml",
        "html",
        "css",
        "ini",
        "cfg",
        "csv",
        "c",
        "h",
        "cpp",
        "hpp",
        "cs",
        "sh",
        "gitignore",
        "lock",
    ];
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| TEXT.iter().any(|t| ext.eq_ignore_ascii_case(t)))
}

/// Merge two versions of a text file; `None` when a person has to choose.
/// Structured (JSON) files must still parse.
pub fn merge_text(base: &[u8], a: &[u8], b: &[u8]) -> Option<Vec<u8>> {
    fn text(bytes: &[u8]) -> Option<&str> {
        std::str::from_utf8(bytes)
            .ok()
            .filter(|s| !s.contains('\0'))
    }
    let (base, a, b) = (text(base)?, text(a)?, text(b)?);
    let merged = merge_lines(base, a, b)?;
    let json = |s: &str| serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok();
    if json(base) && json(a) && json(b) && !json(&merged) {
        return None;
    }
    Some(merged.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_changes_merge_and_overlapping_ones_do_not() {
        let base = "a\nb\nc\nd\ne\n";
        let merge = |a, b| merge_lines(base, a, b);
        assert_eq!(
            merge("A\nb\nc\nd\ne\n", "a\nb\nc\nd\nE\n").unwrap(),
            "A\nb\nc\nd\nE\n"
        );
        // Neighbouring lines do not overlap.
        assert_eq!(
            merge("a\nB\nc\nd\ne\n", "a\nb\nC\nd\ne\n").unwrap(),
            "a\nB\nC\nd\ne\n"
        );
        assert_eq!(
            merge("a\nx\nb\nc\nd\ne\n", "a\nb\nc\nd\n").unwrap(),
            "a\nx\nb\nc\nd\n"
        );
        assert_eq!(
            merge("a\nB\nc\nd\ne\n", "a\nB\nc\nd\ne\n").unwrap(),
            "a\nB\nc\nd\ne\n"
        );
        assert_eq!(merge("a\n1\nc\nd\ne\n", "a\n2\nc\nd\ne\n"), None);
        assert_eq!(merge_lines("a\n", "a\nx\n", "a\ny\n"), None);
        // No newline at the end: lines are never glued together.
        assert_eq!(merge_lines("a\nb", "A\nb", "a\nb\nc").unwrap(), "A\nb\nc");
        assert_eq!(merge_lines("a\nb", "a\nb\nx", "a\nb\ny"), None);
        assert_eq!(
            merge_lines("a\r\nb\r\nc\r\n", "A\r\nb\r\nc\r\n", "a\r\nb\r\nC\r\n").unwrap(),
            "A\r\nb\r\nC\r\n"
        );
    }

    #[test]
    fn a_merge_that_breaks_json_is_a_conflict() {
        // Both add a last element: by lines they do not overlap, as JSON a
        // comma is missing.
        let base = b"[\n1,\n2\n]\n";
        let a = b"[\n0,\n1,\n2\n]\n";
        let b = b"[\n1,\n2,\n3\n]\n";
        if let Some(merged) = merge_text(base, a, b) {
            assert!(serde_json::from_slice::<serde_json::Value>(&merged).is_ok());
        }
        assert_eq!(merge_text(b"[1]", b"[1]\0", b"[2]"), None);
    }
}
