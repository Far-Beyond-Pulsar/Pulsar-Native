//! `docs`: the documentation in the `docs` submodule still matches itself and this repository.
//!
//! It reports, in every page under `docs/public/docs`:
//!
//! - a link to a page, a heading or a picture that does not exist;
//! - a path of this repository in inline code (`crates/...`, `scripts/...`) that does not exist, so a
//!   moved or deleted file shows up as a stale page;
//! - a `json` or `toml` code block that does not parse.
//!
//! A path or block that is meant to be a placeholder is left alone: anything with `<`, `*`, `{` or
//! `...`, and a block that holds `...` or a `//` comment.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::{disk, Result};

/// The folders whose paths a page is expected to spell exactly. A project has `assets/` and
/// `plugins/` folders of its own, so only the repository's parts of those count.
const REPO_FOLDERS: &[&str] = &[
    "crates/",
    "plugins/vendor/",
    "plugins/installed/",
    "scripts/",
    "tools/",
    "assets/examples/",
    "architecture/",
];

/// Submodules with a repository of their own, whose pages spell paths from its root.
const SUBMODULE_ROOTS: &[&str] = &[
    "docs",
    "crates/renderer/helio",
    "crates/ui/wgpui-component",
    "crates/third-party/graphy",
    "crates/external/scenedb",
    "crates/external/pulsar-profiling",
];

/// Names that look like paths and are not: methods of the MCP protocol.
const NOT_PATHS: &[&str] = &["tools/list", "tools/call"];

pub fn run(root: &Path) -> Result<bool> {
    let pages_root = root.join("docs/public/docs");
    if !disk::exists(&pages_root) {
        return Err(format!(
            "{} is missing: run `just submodule-init`",
            pages_root.display()
        )
        .into());
    }
    let mut pages = disk::files(&pages_root, &|_| true)?;
    pages.retain(|page| page.extension().is_some_and(|e| e == "md"));

    let checker = Checker::new(root, &pages_root);
    let mut anchors: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for page in &pages {
        anchors.insert(page.clone(), headings(&disk::read(page)?));
    }
    let mut problems = Vec::new();
    for page in &pages {
        let text = disk::read(page)?;
        let name = page
            .strip_prefix(root)
            .unwrap_or(page)
            .display()
            .to_string();
        for (line, problem) in checker.check(page, &text, &anchors) {
            problems.push(format!("{name}:{line}: {problem}"));
        }
    }
    for problem in &problems {
        println!("{problem}");
    }
    println!("docs: {} pages, {} problems", pages.len(), problems.len());
    Ok(problems.is_empty())
}

/// The anchors a page offers, made the way the website makes them (GitHub's slugs).
fn headings(text: &str) -> HashSet<String> {
    let link = Regex::new(r"\[([^\]]*)\]\([^)]*\)").expect("a fixed pattern");
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut anchors = HashSet::new();
    for (_, line) in prose_lines(text) {
        let title = line.trim_start_matches('#');
        if title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let slug = slug(&link.replace_all(title.trim(), "$1"));
        let count = seen.entry(slug.clone()).or_insert(0);
        anchors.insert(if *count == 0 {
            slug.clone()
        } else {
            format!("{slug}-{count}")
        });
        *count += 1;
    }
    anchors
}

fn slug(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// The lines outside fenced code blocks, with their numbers.
fn prose_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut fence: Option<&str> = None;
    text.lines().enumerate().filter_map(move |(i, line)| {
        let trimmed = line.trim_start();
        match fence {
            Some(open) => {
                if trimmed.starts_with(open) {
                    fence = None;
                }
                None
            }
            None if trimmed.starts_with("```") => {
                fence = Some(if trimmed.starts_with("````") {
                    "````"
                } else {
                    "```"
                });
                None
            }
            None => Some((i + 1, line)),
        }
    })
}

struct Checker<'a> {
    root: &'a Path,
    pages_root: &'a Path,
    link: Regex,
    code: Regex,
}

impl<'a> Checker<'a> {
    fn new(root: &'a Path, pages_root: &'a Path) -> Self {
        Self {
            root,
            pages_root,
            link: Regex::new(r#"\]\(([^)\s]+)(?:\s+"[^"]*")?\)"#).expect("a fixed pattern"),
            code: Regex::new(r"`([^`]+)`").expect("a fixed pattern"),
        }
    }

    fn check(
        &self,
        page: &Path,
        text: &str,
        anchors: &HashMap<PathBuf, HashSet<String>>,
    ) -> Vec<(usize, String)> {
        let mut problems = Vec::new();
        for (number, line) in prose_lines(text) {
            // Links written inside inline code are examples, not links.
            let without_code = self.code.replace_all(line, "``");
            for found in self.link.captures_iter(&without_code) {
                if let Some(problem) = self.link_problem(page, &found[1], anchors) {
                    problems.push((number, problem));
                }
            }
            for found in self.code.captures_iter(line) {
                if let Some(problem) = self.path_problem(&found[1]) {
                    problems.push((number, problem));
                }
            }
        }
        problems.extend(block_problems(text));
        problems
    }

    fn link_problem(
        &self,
        page: &Path,
        target: &str,
        anchors: &HashMap<PathBuf, HashSet<String>>,
    ) -> Option<String> {
        if target.contains("://") || target.starts_with("mailto:") {
            return None;
        }
        let (path, anchor) = match target.split_once('#') {
            Some((path, anchor)) => (path, Some(anchor)),
            None => (target, None),
        };
        let file = if path.is_empty() {
            page.to_path_buf()
        } else {
            let base = match path.strip_prefix("/docs/") {
                // The website serves `/docs/assets` from `public/assets`, beside the pages.
                Some(rest) if rest.starts_with("assets/") => self.pages_root.join("..").join(rest),
                Some(rest) => self.pages_root.join(rest),
                // Another part of the website.
                None if path.starts_with('/') => return None,
                None => page.parent()?.join(path),
            };
            match resolve(&base) {
                Some(file) => file,
                None => return Some(format!("broken link: {target}")),
            }
        };
        let anchor = anchor.filter(|a| !a.is_empty())?;
        let known = anchors.get(&normalize(&file))?;
        (!known.contains(anchor)).then(|| format!("no such heading: {target}"))
    }

    fn path_problem(&self, code: &str) -> Option<String> {
        if !REPO_FOLDERS.iter().any(|folder| code.starts_with(folder))
            || NOT_PATHS.contains(&code)
            || code.contains(['<', '>', '*', '{', '}', ' ', '$', '(', '?', '|'])
            || code.contains("...")
            || code.contains("::")
            // `my_tool` and the like are the names a how-to page tells the reader to choose.
            || code.contains("/my_")
            || code.contains("_my_")
        {
            return None;
        }
        // `file.rs:12` names a line of a file.
        let path = code.split(':').next()?.trim_end_matches('/');
        let found = disk::exists(&self.root.join(path))
            || SUBMODULE_ROOTS
                .iter()
                .any(|sub| disk::exists(&self.root.join(sub).join(path)));
        (!found).then(|| format!("no such path in the repository: {code}"))
    }
}

/// The page or file a link's path names.
fn resolve(base: &Path) -> Option<PathBuf> {
    let base = normalize(base);
    if disk::is_file(&base) {
        return Some(base);
    }
    let mut page = base.clone().into_os_string();
    page.push(".md");
    let page = PathBuf::from(page);
    if disk::is_file(&page) {
        return Some(page);
    }
    let index = base.join("index.md");
    disk::is_file(&index).then_some(index)
}

/// `path` without its `.` and `..` components.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The `json` and `toml` blocks that do not parse.
fn block_problems(text: &str) -> Vec<(usize, String)> {
    let mut problems = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((start, line)) = lines.next() {
        let Some(info) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        let indent = line.len() - line.trim_start().len();
        let mut body = String::new();
        for (_, line) in lines.by_ref() {
            if line.trim_start().starts_with("```") {
                break;
            }
            body.push_str(line.get(indent..).unwrap_or(""));
            body.push('\n');
        }
        if body.contains("...") || body.contains('…') || body.contains("//") {
            continue;
        }
        // A block that starts with a key shows members of an object.
        let json = match body.trim_start().starts_with('"') && body.contains(':') {
            true => format!("{{{body}}}"),
            false => body.clone(),
        };
        let error = match info.trim() {
            "json" => serde_json::from_str::<serde_json::Value>(&json)
                .err()
                .map(|e| e.to_string()),
            "toml" => body
                .parse::<toml::Table>()
                .err()
                .map(|e| e.message().to_string()),
            _ => None,
        };
        if let Some(error) = error {
            problems.push((
                start + 1,
                format!("the {} block does not parse: {error}", info.trim()),
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    #![expect(clippy::disallowed_methods)]

    use super::*;

    #[test]
    fn a_heading_makes_the_anchor_the_website_makes() {
        let anchors =
            headings("## Release packages\n## The `.level` file (format)\n## Twice\n## Twice\n");
        for anchor in [
            "release-packages",
            "the-level-file-format",
            "twice",
            "twice-1",
        ] {
            assert!(anchors.contains(anchor), "{anchor}: {anchors:?}");
        }
    }

    #[test]
    fn a_heading_inside_a_code_block_is_not_an_anchor() {
        assert!(headings("```bash\n# Comment\n```\n").is_empty());
    }

    #[test]
    fn a_broken_block_is_reported_and_a_shortened_one_is_not() {
        assert_eq!(block_problems("```json\n{\"a\": }\n```\n").len(), 1);
        assert!(block_problems("```json\n{\"a\": ...}\n```\n").is_empty());
        assert!(block_problems("- item\n\n  ```toml\n  a = 1\n  ```\n").is_empty());
    }

    #[test]
    fn links_and_repository_paths_are_checked() {
        let dir = std::env::temp_dir().join(format!("repo_check_docs_{}", std::process::id()));
        let pages = dir.join("docs/public/docs/a");
        std::fs::create_dir_all(&pages).unwrap();
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("scripts/real.sh"), "").unwrap();
        std::fs::write(pages.join("index.md"), "## Here\n").unwrap();
        let page = pages.join("page.md");
        let text = "[ok](/docs/a#here) [ok](./index.md) [bad](/docs/a/gone) [bad](/docs/a#gone)\n\
                    `scripts/real.sh` `scripts/<name>.sh` `scripts/gone.sh`\n";
        std::fs::write(&page, text).unwrap();
        let pages_root = dir.join("docs/public/docs");
        let checker = Checker::new(&dir, &pages_root);
        let anchors = HashMap::from([(pages.join("index.md"), headings("## Here\n"))]);
        let problems: Vec<String> = checker
            .check(&page, text, &anchors)
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            problems,
            [
                "broken link: /docs/a/gone",
                "no such heading: /docs/a#gone",
                "no such path in the repository: scripts/gone.sh",
            ]
        );
    }
}
