//! The style ratchet: first-party Rust against the conventions in `CONTRIBUTING.md`, as
//! `architecture/STYLE.md` describes.
//!
//! It reads the tracked `.rs` files without parsing them and counts, per file, what breaks a
//! [`RULES`] entry. `architecture/style-baseline.json` holds the counts that are accepted. A count
//! above its entry fails, so the list only shrinks; `--update` lowers it.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::process::Command;

use regex::Regex;

use crate::{code, disk, Result};

const BASELINE: &str = "architecture/style-baseline.json";
const ABOUT: &str = "Shrink-only style baseline (architecture/STYLE.md). Per rule, per file: \
    the violation count (file_length: the line count). Never edit by hand; \
    `just style --update` only lowers it.";

const FN_MAX: usize = 100;
const FILE_MAX: usize = 600;
const TEST_FILE_MAX: usize = 1500;

const RULES: [&str; 6] = [
    "fn_length",
    "file_length",
    "process_comments",
    "println",
    "unwrap",
    "pub_result_string",
];

/// Separate repositories or vendored code; each audits itself.
const EXCLUDED: [&str; 6] = [
    "plugins/vendor/",
    "crates/renderer/helio/",
    "crates/third-party/",
    "crates/ui/wgpui",
    "crates/external/",
    "target/",
];

/// How often each file breaks each rule, by rule and then file.
type Counts = BTreeMap<String, BTreeMap<String, usize>>;

struct Patterns {
    function: Regex,
    test_attribute: Regex,
    attribute: Regex,
    test_module: Regex,
    inner_test: Regex,
    public: Regex,
    result: Regex,
    println: Regex,
    println_allowed: Regex,
    unwrap: Regex,
    todo: Regex,
    phase: Regex,
    priority: Regex,
    issue: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            function: Regex::new(r"\bfn\s+[A-Za-z_]\w*")?,
            test_attribute: Regex::new(r"#\[\s*(?:cfg\s*\(\s*test\s*\)|(?:\w+::)*test\b[^\]]*)\]")?,
            attribute: Regex::new(r"^\s*#\[[^\]]*\]")?,
            test_module: Regex::new(
                r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;",
            )?,
            inner_test: Regex::new(r"^\s*#!\[\s*cfg\s*\(\s*test\s*\)\s*\]")?,
            public: Regex::new(r#"\bpub\s+(?:(?:async|const|unsafe|extern(?:\s+"[^"]*")?)\s+)*$"#)?,
            result: Regex::new(r"\bResult\s*<")?,
            println: Regex::new(r"\b(?:e?println)\s*!")?,
            println_allowed: Regex::new(r"//\s*style:\s*allow\s+println\s+-\s+\S")?,
            unwrap: Regex::new(r"\.\s*unwrap\s*\(\s*\)")?,
            todo: Regex::new(r"TODO\(#[0-9]+\):\s*\S")?,
            phase: Regex::new(r"\bPhase [0-9]")?,
            priority: Regex::new(r"\bP[0-9]\b")?,
            // Not `&#123;`, an HTML character reference.
            issue: Regex::new(r"(?:^|[^&])#[0-9]{3,}\b")?,
        })
    }
}

/// A tracked file and what the rules read of it.
struct Source {
    text: String,
    code: String,
}

impl Source {
    fn new(text: String) -> Self {
        let text = text.trim_start_matches('\u{feff}').to_owned();
        let code = code::code_of(&text);
        Self { text, code }
    }

    fn line_of(&self, at: usize) -> usize {
        self.code[..at].matches('\n').count() + 1
    }
}

/// Where the item starting at `at` ends, and where its braces open if it has them: its first `;`
/// or braced block outside parentheses and square brackets.
fn body(code: &str, mut at: usize) -> Option<(usize, Option<usize>)> {
    let bytes = code.as_bytes();
    while at < bytes.len() {
        match bytes[at] {
            b'(' | b'[' => {
                at = code::group_end(code, at);
                continue;
            }
            b';' => return Some((at + 1, None)),
            b'{' => {
                let end = code::group_end(code, at);
                return (bytes[end - 1] == b'}').then_some((end, Some(at)));
            }
            _ => at += 1,
        }
    }
    None
}

/// The `#[cfg(test)]` and `#[test]` items.
fn test_items(patterns: &Patterns, code: &str) -> Vec<Range<usize>> {
    let items = patterns.test_attribute.find_iter(code).filter_map(|found| {
        let mut at = found.end();
        while let Some(more) = patterns.attribute.find(&code[at..]) {
            at += more.end();
        }
        body(code, at).map(|(end, _)| found.start()..end)
    });
    items.collect()
}

fn is_test_path(path: &str) -> bool {
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = name.strip_suffix(".rs").unwrap_or(name);
    dirs.split('/').any(|d| d == "tests" || d == "benches")
        || stem == "tests"
        || stem.ends_with("_tests")
        || stem.ends_with("_test")
        || stem.starts_with("test_")
}

/// The files that a `#[cfg(test)] mod x;` declares.
fn declared_tests(patterns: &Patterns, sources: &BTreeMap<String, Source>) -> HashSet<String> {
    let mut declared = HashSet::new();
    for (path, source) in sources {
        let (base, name) = path.rsplit_once('/').unwrap_or(("", path));
        let own = match name {
            "mod.rs" | "lib.rs" | "main.rs" => format!("{base}/"),
            _ => format!("{}/", path.strip_suffix(".rs").unwrap_or(path)),
        };
        let own = own.trim_start_matches('/');
        for found in patterns.test_module.captures_iter(&source.code) {
            declared.insert(format!("{own}{}.rs", &found[1]));
            declared.insert(format!("{own}{}/mod.rs", &found[1]));
        }
    }
    declared
}

/// The directories of the crates that have a `main.rs` and no `lib.rs`: all command line code.
fn binary_only(sources: &BTreeMap<String, Source>) -> Vec<String> {
    let mains = sources.keys().filter_map(|path| {
        let src = path.strip_suffix("main.rs")?;
        let only = src.ends_with("/src/") && !sources.contains_key(&format!("{src}lib.rs"));
        only.then(|| src.to_owned())
    });
    mains.collect()
}

/// Whether the file is a program, whose output is its interface.
fn prints_by_design(path: &str, binary_only: &[String]) -> bool {
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", path));
    matches!(name, "main.rs" | "build.rs")
        || dirs.split('/').any(|d| d == "examples" || d == "bin")
        || path.starts_with("tools/")
        || binary_only.iter().any(|dir| path.starts_with(dir.as_str()))
}

/// Whether the print on 1-based `line` says why, there or on the line above.
fn print_allowed(patterns: &Patterns, lines: &[&str], line: usize) -> bool {
    lines[line.saturating_sub(2)..line]
        .iter()
        .any(|l| patterns.println_allowed.is_match(l))
}

/// The arguments of the generic list whose `<` ends just before `at`.
fn generics(signature: &str, mut at: usize) -> Vec<&str> {
    let bytes = signature.as_bytes();
    let (mut depth, mut nested, mut from) = (1, 0i32, at);
    let mut arguments = Vec::new();
    while at < bytes.len() && depth > 0 {
        match bytes[at] {
            b'<' => (depth, nested) = (depth + 1, nested + 1),
            b'>' => (depth, nested) = (depth - 1, nested - 1),
            b'(' | b'[' => nested += 1,
            b')' | b']' => nested -= 1,
            b',' if nested == 0 => {
                arguments.push(&signature[from..at]);
                from = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    if depth == 0 {
        arguments.push(&signature[from..at - 1]);
    }
    arguments.retain(|a| !a.trim().is_empty());
    arguments.into_iter().map(str::trim).collect()
}

fn returns_result_string(patterns: &Patterns, signature: &str) -> bool {
    // The arrow's `>` closes no generic list.
    let signature = signature.replace("->", "--");
    let found = patterns.result.find_iter(&signature).any(|result| {
        matches!(
            generics(&signature, result.end())[..],
            [
                _,
                "String" | "std::string::String" | "alloc::string::String"
            ]
        )
    });
    found
}

fn process_comment_lines(patterns: &Patterns, text: &str) -> usize {
    let mut count = 0;
    for (_, comment) in code::comments(text) {
        let is_line = comment.starts_with("//");
        for line in comment.split('\n') {
            let line = patterns.todo.replace_all(line, "");
            let names_process = patterns.phase.is_match(&line)
                || patterns.issue.is_match(&line)
                || (is_line && patterns.priority.is_match(&line));
            count += usize::from(names_process);
        }
    }
    count
}

/// One file's counts, in the order of [`RULES`].
fn measure_file(patterns: &Patterns, source: &Source, test_file: bool, prints: bool) -> [usize; 6] {
    let code = source.code.as_str();
    let tests = if test_file {
        Vec::new()
    } else {
        test_items(patterns, code)
    };
    let shipped = |at: usize| !test_file && !tests.iter().any(|t| t.contains(&at));

    let (mut long, mut stringly) = (0, 0);
    for function in patterns.function.find_iter(code) {
        let Some((end, brace)) = body(code, function.end()) else {
            continue;
        };
        let start = function.start();
        if brace.is_some() && source.line_of(end - 1) - source.line_of(start) + 1 > FN_MAX {
            long += 1;
        }
        let mut before = start.saturating_sub(60);
        while !code.is_char_boundary(before) {
            before -= 1;
        }
        if shipped(start)
            && patterns.public.is_match(&code[before..start])
            && returns_result_string(patterns, &code[function.end()..brace.unwrap_or(end)])
        {
            stringly += 1;
        }
    }

    let lines = source.text.lines().count();
    let limit = if test_file { TEST_FILE_MAX } else { FILE_MAX };
    let unwraps = patterns
        .unwrap
        .find_iter(code)
        .filter(|m| shipped(m.start()));
    let printed = if prints {
        0
    } else {
        let text: Vec<&str> = source.text.split('\n').collect();
        patterns
            .println
            .find_iter(code)
            .filter(|m| shipped(m.start()))
            .filter(|m| !print_allowed(patterns, &text, source.line_of(m.start())))
            .count()
    };
    [
        long,
        if lines > limit { lines } else { 0 },
        process_comment_lines(patterns, &source.text),
        printed,
        unwraps.count(),
        stringly,
    ]
}

fn measure(patterns: &Patterns, sources: &BTreeMap<String, Source>) -> Counts {
    let declared = declared_tests(patterns, sources);
    let binaries = binary_only(sources);
    let mut counts: Counts = RULES
        .iter()
        .map(|rule| (rule.to_string(), BTreeMap::new()))
        .collect();
    for (path, source) in sources {
        let test_file = is_test_path(path)
            || declared.contains(path)
            || patterns.inner_test.is_match(&source.code);
        let prints = prints_by_design(path, &binaries);
        let found = measure_file(patterns, source, test_file, prints);
        for (rule, count) in RULES.iter().zip(found) {
            if count > 0 {
                counts
                    .entry(rule.to_string())
                    .or_default()
                    .insert(path.clone(), count);
            }
        }
    }
    counts
}

fn sources(root: &Path) -> Result<BTreeMap<String, Source>> {
    let output = Command::new("git")
        .args(["ls-files", "-z", "--", "*.rs"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git is needed to list the tracked files: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let mut sources = BTreeMap::new();
    for path in String::from_utf8_lossy(&output.stdout).split('\0') {
        let file = root.join(path);
        let excluded = EXCLUDED.iter().any(|prefix| path.starts_with(prefix));
        if !path.is_empty() && !excluded && disk::is_file(&file) {
            sources.insert(path.to_owned(), Source::new(disk::read(&file)?));
        }
    }
    Ok(sources)
}

fn baseline(text: &str) -> Result<Counts> {
    let mut data: serde_json::Value = serde_json::from_str(text)?;
    Ok(serde_json::from_value(data["rules"].take())?)
}

fn written(counts: &Counts) -> Result<String> {
    let data = serde_json::json!({
        "about": ABOUT,
        "limits": {"fn_length": FN_MAX, "file_length": FILE_MAX, "test_file_length": TEST_FILE_MAX},
        "rules": counts,
    });
    Ok(serde_json::to_string_pretty(&data)? + "\n")
}

/// A file whose count of a rule differs from the baseline's.
struct Change<'a> {
    rule: &'static str,
    file: &'a str,
    was: usize,
    now: usize,
}

fn changes<'a>(now: &'a Counts, was: &'a Counts) -> Vec<Change<'a>> {
    let mut changes = Vec::new();
    for rule in RULES {
        let files: Vec<&BTreeMap<String, usize>> = [now, was]
            .iter()
            .filter_map(|counts| counts.get(rule))
            .collect();
        let mut names: Vec<&String> = files.iter().flat_map(|f| f.keys()).collect();
        names.sort();
        names.dedup();
        for file in names {
            let count = |counts: &Counts| {
                let found = counts.get(rule).and_then(|f| f.get(file));
                found.copied().unwrap_or(0)
            };
            let (was, now) = (count(was), count(now));
            if was != now {
                changes.push(Change {
                    rule,
                    file,
                    was,
                    now,
                });
            }
        }
    }
    changes
}

fn print_totals(counts: &Counts) {
    for rule in RULES {
        let files = counts.get(rule);
        let count = files.map_or(0, BTreeMap::len);
        if rule == "file_length" {
            println!("  {rule:18} {count} files over the limit");
        } else {
            let total: usize = files.map_or(0, |f| f.values().sum());
            println!("  {rule:18} {total} violations in {count} files");
        }
    }
}

fn print_report(counts: &Counts) {
    print_totals(counts);
    for rule in RULES {
        let mut worst: Vec<(&String, &usize)> = counts.get(rule).into_iter().flatten().collect();
        worst.sort_by(|a, b| b.1.cmp(a.1));
        println!("\n{rule}: worst files");
        for (file, count) in worst.into_iter().take(5) {
            println!("  {count:6}  {file}");
        }
    }
}

pub fn run(root: &Path, update: bool, allow_increase: bool, report: bool) -> Result<bool> {
    let now = measure(&Patterns::new()?, &sources(root)?);
    if report {
        print_report(&now);
        return Ok(true);
    }
    let path = root.join(BASELINE);
    let was = if disk::exists(&path) {
        Some(baseline(&disk::read(&path)?)?)
    } else {
        None
    };
    let empty = Counts::new();
    let changed = changes(&now, was.as_ref().unwrap_or(&empty));
    let (rises, falls): (Vec<&Change>, Vec<&Change>) = changed.iter().partition(|c| c.now > c.was);

    if update {
        if was.is_some() && !rises.is_empty() && !allow_increase {
            println!(
                "refusing to raise the baseline (pass --allow-increase only for a pure move or split):"
            );
            for c in rises {
                println!("  {}: {}: {} -> {}", c.rule, c.file, c.was, c.now);
            }
            return Ok(false);
        }
        disk::write(&path, &written(&now)?)?;
        println!("wrote {BASELINE}");
        print_totals(&now);
        return Ok(true);
    }
    if was.is_none() {
        println!("{BASELINE} is missing: run `just style --update` to create it");
        return Ok(false);
    }
    if !rises.is_empty() {
        println!("style: new violations (fix them; the baseline only shrinks):");
        for c in rises {
            let note = if c.was == 0 {
                "new file".to_owned()
            } else {
                format!("was {}", c.was)
            };
            println!("  {}: {}: {} ({note})", c.rule, c.file, c.now);
        }
        println!("rules and how to fix each: architecture/STYLE.md");
        return Ok(false);
    }
    println!("style: ok");
    print_totals(&now);
    if !falls.is_empty() {
        println!(
            "\nbaseline can shrink ({} entries improved): run `just style --update`",
            falls.len()
        );
        for c in falls.iter().take(20) {
            println!("  {}: {}: {} -> {}", c.rule, c.file, c.was, c.now);
        }
        if falls.len() > 20 {
            println!("  ... and {} more", falls.len() - 20);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The counts of `text` as the file `path`, by the name of each rule that is broken.
    fn counts(path: &str, text: &str) -> Vec<(String, usize)> {
        let sources = BTreeMap::from([(path.to_owned(), Source::new(text.to_owned()))]);
        let found = measure(&Patterns::new().unwrap(), &sources);
        found
            .into_iter()
            .filter_map(|(rule, files)| Some((rule, *files.get(path)?)))
            .collect()
    }

    #[test]
    fn each_rule_counts_what_breaks_it() {
        let long = format!("fn long() {{\n{}}}\n", "\n".repeat(FN_MAX));
        for (text, rule, count) in [
            (long.as_str(), "fn_length", 1),
            (&"\n".repeat(FILE_MAX + 1), "file_length", FILE_MAX + 1),
            ("// Phase 2\n/* see #1234 */", "process_comments", 2),
            ("fn a() { println!(); }", "println", 1),
            ("fn a() { b().unwrap(); }", "unwrap", 1),
            (
                "pub async fn a() -> Result<Vec<(u8, u8)>, String> {}",
                "pub_result_string",
                1,
            ),
        ] {
            assert_eq!(
                counts("crates/a/src/lib.rs", text),
                [(rule.to_owned(), count)],
                "{text}"
            );
        }
    }

    #[test]
    fn what_follows_the_rules_passes() {
        for text in [
            "// TODO(#1234): say why\n// &#123;\n/* P1 */",
            "// style: allow println - the report\nfn a() { println!(); }",
            "fn a() -> Result<(), String> { \"x.unwrap()\"; Ok(()) }",
            "#[cfg(test)]\nmod tests { fn a() { b().unwrap(); println!(); } }",
            "#[tokio::test]\n#[ignore]\nasync fn a() { b().unwrap(); }",
        ] {
            assert!(counts("crates/a/src/lib.rs", text).is_empty(), "{text}");
        }
        assert!(counts("crates/a/tests/b.rs", "fn a() { b().unwrap(); }").is_empty());
        assert!(counts("tools/a/src/lib.rs", "fn a() { println!(); }").is_empty());
    }

    #[test]
    fn a_test_module_in_its_own_file_is_test_code() {
        let source = |text: &str| Source::new(text.to_owned());
        let sources = BTreeMap::from([
            ("a/src/b.rs".to_owned(), source("#[cfg(test)]\nmod checks;")),
            (
                "a/src/b/checks.rs".to_owned(),
                source("fn a() { b().unwrap(); }"),
            ),
        ]);
        let found = measure(&Patterns::new().unwrap(), &sources);
        assert!(found["unwrap"].is_empty());
    }

    #[test]
    fn the_baseline_reads_back_what_it_wrote() {
        let counts = Counts::from([("unwrap".to_owned(), BTreeMap::from([("a.rs".into(), 2)]))]);
        assert_eq!(baseline(&written(&counts).unwrap()).unwrap(), counts);
    }
}
