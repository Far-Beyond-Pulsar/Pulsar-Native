//! The design gate: the editor's panels take their look from `ui_common::chrome` and
//! `ui_common::tokens`, as the `design-system` skill describes.
//!
//! It reads `crates/editor` without parsing it and counts, in each file, what breaks a [`RULES`]
//! entry. `architecture/design-allowed.txt` holds the counts that were there when the gate came
//! in. A count above its entry fails, and so does an entry that is higher than what is left, so
//! the list only shrinks; `--update` lowers it.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use regex::Regex;

use crate::{code, disk, Result};

const TREE: &str = "crates/editor";
const ALLOWED: &str = "architecture/design-allowed.txt";
const HEADER: &str = "\
# What still breaks the editor's design rules (docs, engine-dev/editor/design-system.md): how often, which
# rule, and where. `just arch` fails when a count rises. After fixing some, lower the counts with
# `cargo repo-check design --update`; never raise one by hand.
";

/// A rule's name in the list, and what to do instead.
const RULES: [(&str, &str); 7] = [
    ("text-size", "use text_xs, text_sm, text_base or text_lg"),
    ("bold", "titles are semibold, the selected item is medium"),
    ("font", "use ui_common::tokens::MONO"),
    ("icon-name", "use the one icon this meaning has"),
    ("icon-size", "use a size of ui_common::tokens"),
    (
        "spacing",
        "use the scale (p_2, gap_2), which follows the font size",
    ),
    ("tooltip", "give an icon-only button a tooltip"),
];

/// How often each file breaks each rule.
type Counts = BTreeMap<(String, String), usize>;

struct Patterns {
    plain: [(&'static str, Regex); 4],
    icon: Regex,
    icon_pixels: Regex,
    button: Regex,
    button_icon: Regex,
    button_says: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            plain: [
                (
                    "text-size",
                    Regex::new(r"\.text_size\(\s*(?:gpui::)?px\(|\.text_(?:xl|2xl|3xl)\(\)")?,
                ),
                (
                    "bold",
                    Regex::new(r"\.font_bold\(\)|\bFontWeight::(?:BOLD|EXTRA_BOLD|BLACK)\b")?,
                ),
                (
                    "icon-name",
                    Regex::new(
                        r"\bIconName::(?:WarningTriangle|XmarkCircle|Xmark|EyeClosed|RefreshDouble|RefreshCircle|Bin)\b",
                    )?,
                ),
                (
                    "spacing",
                    Regex::new(r"\.(?:[pm][xytblr]?|gap(?:_[xy])?)\(\s*-?\s*(?:gpui::)?px\(")?,
                ),
            ],
            icon: Regex::new(r"\bIcon::(?:new|empty)\(")?,
            icon_pixels: Regex::new(r"\.size\(\s*(?:gpui::)?px\(|Size::Size\(")?,
            button: Regex::new(r"\bButton::new\(")?,
            button_icon: Regex::new(r"\.icon\(")?,
            button_says: Regex::new(r"\.(?:label|child|children|tooltip\w*)\(")?,
        })
    }

    /// The rules a file breaks, one entry each time, with the line.
    fn broken(&self, text: &str) -> Result<Vec<(&'static str, usize)>> {
        let code = code::code_of(text);
        let tests = code::test_items(&code)?;
        let mut found: Vec<(&str, usize)> = Vec::new();
        for (rule, pattern) in &self.plain {
            found.extend(pattern.find_iter(&code).map(|m| (*rule, m.start())));
        }
        found.extend(
            code::strings(text)
                .filter(|(_, s)| *s == "monospace" || s.starts_with("JetBrains"))
                .map(|(at, _)| ("font", at)),
        );
        for icon in self.icon.find_iter(&code) {
            if self
                .icon_pixels
                .is_match(&code[expression(&code, icon.start())])
            {
                found.push(("icon-size", icon.start()));
            }
        }
        for button in self.button.find_iter(&code) {
            let button_code = &code[expression(&code, button.start())];
            if self.button_icon.is_match(button_code) && !self.button_says.is_match(button_code) {
                found.push(("tooltip", button.start()));
            }
        }
        found.retain(|(_, at)| !tests.iter().any(|test| test.contains(at)));
        Ok(found
            .into_iter()
            .map(|(rule, at)| (rule, text[..at].matches('\n').count() + 1))
            .collect())
    }
}

/// The expression starting at `at`, with every method called on it.
fn expression(code: &str, at: usize) -> Range<usize> {
    at..code::item_end(code, at)
}

fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
}

fn listed(text: &str) -> Result<Counts> {
    text.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut words = line.split_whitespace();
            let entry = (|| {
                let count = words.next()?.parse().ok()?;
                let rule = words.next()?.to_owned();
                Some(((words.next()?.to_owned(), rule), count))
            })();
            entry.ok_or_else(|| format!("{ALLOWED}: not `count rule path`: {line}").into())
        })
        .collect()
}

fn list(counts: &Counts) -> String {
    let lines = counts
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|((path, rule), count)| format!("{count} {rule} {path}\n"));
    HEADER.to_owned() + &lines.collect::<String>()
}

pub fn run(root: &Path, update: bool) -> Result<bool> {
    let patterns = Patterns::new()?;
    let enter = |dir: &Path| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        !["target", "tests", "benches", "examples"].contains(&name.as_ref())
    };
    let mut lines: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut files = 0;
    for file in disk::files(&root.join(TREE), &enter)? {
        let path = disk::relative(&file, root).unwrap_or_default();
        if !path.ends_with(".rs") || is_test_file(&path) {
            continue;
        }
        files += 1;
        for (rule, line) in patterns.broken(&disk::read(&file)?)? {
            let key = (path.clone(), rule.to_owned());
            lines.entry(key).or_default().push(line);
        }
    }
    let list_path = root.join(ALLOWED);
    let first = !disk::exists(&list_path);
    let allowed = if first {
        Counts::new()
    } else {
        listed(&disk::read(&list_path)?)?
    };
    let mut errors = Vec::new();
    let mut left = Counts::new();
    for ((path, rule), at) in &lines {
        let key = (path.clone(), rule.clone());
        let may = allowed.get(&key).copied().unwrap_or(0);
        if first && update {
            left.insert(key, at.len());
            continue;
        }
        left.insert(key, at.len().min(may));
        if at.len() > may {
            let instead = RULES
                .iter()
                .find(|(name, _)| name == rule)
                .map_or("", |(_, instead)| instead);
            errors.push(format!(
                "{path}: {rule} {} times, {may} allowed: {instead} (lines {at:?})",
                at.len()
            ));
        }
    }
    let shrunk = allowed.iter().any(|(k, n)| left.get(k).unwrap_or(&0) < n);
    if update {
        disk::write(&list_path, &list(&left))?;
    } else if shrunk {
        errors.push(format!(
            "{ALLOWED} allows more than is left: run `cargo repo-check design --update`"
        ));
    }
    println!(
        "design: {files} files read, {} old exceptions, {} errors",
        left.values().sum::<usize>(),
        errors.len()
    );
    for error in &errors {
        println!("error: {error}");
    }
    Ok(errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Vec<&'static str> {
        let found = Patterns::new().unwrap().broken(text).unwrap();
        found.into_iter().map(|(rule, _)| rule).collect()
    }

    #[test]
    fn each_rule_finds_what_breaks_it() {
        for (text, rule) in [
            ("div().text_size(px(11.))", "text-size"),
            ("div().text_2xl()", "text-size"),
            ("div().font_weight(gpui::FontWeight::BOLD)", "bold"),
            ("div().font_family(\"monospace\")", "font"),
            ("Icon::new(IconName::Xmark)", "icon-name"),
            (
                "Icon::new(if a { b } else { c })\n.size(px(13.))",
                "icon-size",
            ),
            ("div().px(px(5.))", "spacing"),
            ("Button::new(\"x\").ghost().icon(IconName::Plus)", "tooltip"),
        ] {
            assert_eq!(rules(text), [rule], "{text}");
        }
    }

    #[test]
    fn what_follows_the_rules_passes() {
        for text in [
            "div().text_sm().px_3().w(px(40.)).font_family(tokens::MONO)",
            "Icon::new(IconName::Close).size(tokens::ICON_ROW)",
            "div().size(px(48.)).child(Icon::new(icon).small())",
            "Button::new(\"x\").icon(IconName::Plus).tooltip(\"Add\")",
            "Button::new(\"x\").icon(IconName::Plus).label(\"Add\")",
            "// .text_size(px(11.))",
            "#[cfg(test)]\nmod tests { fn a() { div().px(px(5.)); } }",
        ] {
            assert!(rules(text).is_empty(), "{text}: {:?}", rules(text));
        }
    }

    #[test]
    fn the_list_reads_back_what_it_wrote() {
        let counts = Counts::from([(("a.rs".to_owned(), "bold".to_owned()), 2)]);
        assert_eq!(listed(&list(&counts)).unwrap(), counts);
    }
}
