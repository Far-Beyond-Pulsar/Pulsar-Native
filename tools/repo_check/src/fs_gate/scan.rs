//! Where a file's attributes lift the ban on the disk: `allow`, `expect` or `warn` of the lint,
//! of a group that holds it, or of all warnings.
//!
//! Not findings: `#[cfg(test)]` items; what holds in test builds only (`cfg_attr(test, ..)`: Clippy
//! checks the same code without it too); an attribute on one item that calls
//! `create_shader_module`, the other method Helio bans, and nothing of the disk; and a group
//! allowed on an item that denies the ban again (`#[allow(clippy::all)]
//! #[deny(clippy::disallowed_methods)]`, generated code).

use regex::Regex;

use super::methods::PATH_METHODS;
use crate::code::{code_of, group_end, item_end};
use crate::Result;

struct Patterns {
    /// The lint, its old name, and what else switches it off.
    lint: Regex,
    lifts: Regex,
    restores: Regex,
    cfg_test: Regex,
    only_in_tests: Regex,
    /// What reaches the disk in an item's text (RustEmbed's derive does in a debug build).
    disk: Regex,
    attribute: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        let paths = PATH_METHODS.join("|");
        Ok(Self {
            lint: Regex::new(r"clippy\s*::\s*(?:disallowed_methods?|all|style)\b|\bwarnings\b")?,
            lifts: Regex::new(r"\b(?:allow|expect|warn)\s*\(([^()]*)\)")?,
            restores: Regex::new(
                r"\b(?:deny|forbid)\s*\([^()]*clippy\s*::\s*disallowed_methods\b",
            )?,
            cfg_test: Regex::new(r"cfg\s*\(\s*(?:test\b|all\s*\(\s*test\b)")?,
            only_in_tests: Regex::new(r"^#\s*!?\s*\[\s*cfg_attr\s*\(\s*test\s*,")?,
            disk: Regex::new(&format!(
                r"\bfs\s*::|\bfs\b\s*[,;}}]|\bFile\s*::|\bOpenOptions\b|\bDirBuilder\b|\bMmap\w*|\bRustEmbed\b|\.\s*(?:{paths})\s*\(|\bPath\s*::\s*(?:{paths})\b"
            ))?,
            attribute: Regex::new(r"#\s*(!?)\s*\[")?,
        })
    }
}

/// The attributes on one item (or one inner attribute) starting at `at`, and where they end.
fn attribute_run<'a>(
    patterns: &Patterns,
    code: &'a str,
    mut at: usize,
    inner: bool,
) -> (Vec<(usize, &'a str)>, usize) {
    let mut attributes = Vec::new();
    while let Some(head) = patterns.attribute.captures_at(code, at) {
        let (Some(whole), Some(bang)) = (head.get(0), head.get(1)) else {
            break;
        };
        if whole.start() != at || bang.as_str().is_empty() == inner {
            break;
        }
        let end = group_end(code, whole.end() - 1);
        attributes.push((at, &code[at..end]));
        at = code.len() - code[end..].trim_start().len();
        if inner {
            break;
        }
    }
    (attributes, at)
}

/// The lines where a file's attributes lift the ban on the disk.
pub fn lifted(text: &str) -> Result<Vec<usize>> {
    let patterns = Patterns::new()?;
    let code = code_of(text);
    let (mut lines, mut i) = (Vec::new(), 0);
    while let Some(first) = patterns.attribute.captures_at(&code, i) {
        let (Some(whole), Some(bang)) = (first.get(0), first.get(1)) else {
            break;
        };
        let inner = bang.as_str() == "!";
        let (attributes, at) = attribute_run(&patterns, &code, whole.start(), inner);
        i = at;
        let end = if inner {
            code.len()
        } else {
            item_end(&code, at)
        };
        if attributes
            .iter()
            .any(|(_, a)| patterns.cfg_test.is_match(a))
        {
            i = end;
            continue;
        }
        let item = &code[at..end];
        if !inner && item.contains("create_shader_module") && !patterns.disk.is_match(item) {
            continue;
        }
        for (k, (place, attribute)) in attributes.iter().enumerate() {
            let lifts = !patterns.only_in_tests.is_match(attribute)
                && patterns
                    .lifts
                    .captures_iter(attribute)
                    .any(|m| patterns.lint.is_match(&m[1]));
            if lifts
                && !attributes[k + 1..]
                    .iter()
                    .any(|(_, later)| patterns.restores.is_match(later))
            {
                lines.push(code[..*place].matches('\n').count() + 1);
            }
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests;
