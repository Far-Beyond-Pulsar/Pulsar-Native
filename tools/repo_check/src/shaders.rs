//! The shader row gate: a struct a shader reads from a buffer has the layout of the Rust struct
//! that fills it, or that sizes what the GPU writes there.
//!
//! It reads every `var<uniform>` and `var<storage>` of the repository's WGSL files, indirect
//! arguments among them, finds the declaration of the struct it holds and the `#[repr(C)]` struct
//! of the same crate or repository that stands for it ([`counterpart_names`]), lays out both, and
//! compares the size and the offset of every member the two name alike. Tests are not read.
//!
//! `architecture/shader-rows.txt` names the counterparts no rule finds, and the structs that have
//! none: a shader's own scratch, or bytes Rust writes by hand. A struct in neither fails.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;

use crate::{code, disk, Result};

const LIST: &str = "architecture/shader-rows.txt";
const HEADER: &str = "\
# Structs that shaders bind and `cargo repo-check shaders` cannot pair by name with a Rust struct. Each
# line is `file | WGSL struct | Rust struct`, or `-` for one with no Rust struct: only shaders touch it,
# or Rust writes its bytes by hand, and nothing checks those. A new buffer gets a `#[repr(C)]` struct of
# the same name instead of a line here. `cargo repo-check shaders --update` drops the lines that are no
# longer needed.
";

/// Folders whose shaders and rows no release runs.
const SKIPPED: [&str; 6] = [
    "target",
    "tests",
    "benches",
    "examples",
    "regression",
    "node_modules",
];

/// What `wgpu` and `glam` lay out: type, size, alignment.
const RUST_TYPES: [(&str, u32, u32); 26] = [
    ("u8", 1, 1),
    ("i8", 1, 1),
    ("u16", 2, 2),
    ("i16", 2, 2),
    ("u32", 4, 4),
    ("i32", 4, 4),
    ("f32", 4, 4),
    ("u64", 8, 8),
    ("i64", 8, 8),
    ("f64", 8, 8),
    ("Vec2", 8, 4),
    ("Vec3", 12, 4),
    ("Vec3A", 16, 16),
    ("Vec4", 16, 16),
    ("Quat", 16, 16),
    ("Mat4", 64, 16),
    ("UVec2", 8, 4),
    ("UVec3", 12, 4),
    ("UVec4", 16, 4),
    ("IVec2", 8, 4),
    ("IVec3", 12, 4),
    ("IVec4", 16, 4),
    ("AtomicU32", 4, 4),
    ("DrawIndirectArgs", 16, 4),
    ("DrawIndexedIndirectArgs", 20, 4),
    ("DispatchIndirectArgs", 12, 4),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Language {
    Rust,
    Wgsl,
}

#[derive(Clone, Debug)]
struct Member {
    name: String,
    ty: String,
    size: Option<u32>,
    align: Option<u32>,
}

/// A struct as its source declares it.
#[derive(Clone, Debug)]
struct Declared {
    language: Language,
    /// Its file, and the folder of its crate.
    path: String,
    home: String,
    name: String,
    members: Vec<Member>,
    align: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct Layout {
    /// Each member's name and offset.
    members: Vec<(String, u32)>,
    size: u32,
    align: u32,
}

/// A buffer variable: its file, the struct in it, and whether it is a uniform.
struct Bound {
    path: String,
    home: String,
    name: String,
    uniform: bool,
}

#[derive(Default)]
struct Sources {
    structs: BTreeMap<String, Vec<Declared>>,
    constants: BTreeMap<String, Vec<(String, String)>>,
    bound: Vec<Bound>,
}

/// The repository a crate's folder is in: a plugin's, Helio's, or this one's.
fn repository(home: &str) -> &str {
    let parts = if home.starts_with("plugins/vendor/") {
        3
    } else if home.starts_with("crates/renderer/helio") {
        3
    } else {
        return home;
    };
    let end = home.match_indices('/').nth(parts - 1).map(|(at, _)| at);
    &home[..end.unwrap_or(home.len())]
}

/// The names a Rust struct has that stands for the WGSL struct `name`.
fn counterpart_names(name: &str) -> Vec<String> {
    let bare = name.strip_prefix("Gpu").unwrap_or(name);
    let bare = bare.strip_suffix("Out").unwrap_or(bare);
    let mut names = vec![name.to_owned(), bare.to_owned()];
    for form in ["Gpu*", "*Gpu", "Stored*", "Stored*Gpu", "*Row", "*Args"] {
        names.push(form.replace('*', bare));
    }
    names
}

/// Splits at the commas outside every bracket.
fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut from) = (Vec::new(), 0i32, 0);
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[from..]);
    parts.retain(|p| !p.trim().is_empty());
    parts
}

struct Patterns {
    rust: Regex,
    wgsl: Regex,
    attribute: Regex,
    size: Regex,
    align: Regex,
    constant: Regex,
    bound: Regex,
    word: Regex,
    cast: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            rust: Regex::new(
                r"#\[repr\(C([^\]]*)\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?struct\s+(\w+)\s*\{",
            )?,
            wgsl: Regex::new(r"\bstruct\s+(\w+)\s*\{")?,
            attribute: Regex::new(r"#\[[^\]]*\]|@\w+(?:\([^)]*\))?|\bpub(?:\([^)]*\))?\s")?,
            size: Regex::new(r"@size\(\s*(\d+)")?,
            align: Regex::new(r"\balign\(\s*(\d+)")?,
            constant: Regex::new(r"\bconst\s+(\w+)\s*(?::\s*\w+\s*)?=\s*([^;]+);")?,
            bound: Regex::new(
                r"\bvar<\s*(uniform|storage)[^>]*>\s*\w+\s*:\s*(?:array<\s*)?(\w+)\s*[;,>]",
            )?,
            word: Regex::new(r"(?:\w+::)*\w+")?,
            cast: Regex::new(r"\bas\s+\w+")?,
        })
    }

    fn members(&self, body: &str) -> Option<Vec<Member>> {
        let members = split(body).into_iter().map(|text| {
            let number = |pattern: &Regex| pattern.captures(text)?[1].parse().ok();
            let plain = self.attribute.replace_all(text, "");
            let (name, ty) = plain.split_once(':')?;
            Some(Member {
                name: name.trim().to_owned(),
                ty: ty.split_whitespace().collect::<Vec<_>>().join(" "),
                size: number(&self.size),
                align: number(&self.align),
            })
        });
        members.collect()
    }

    /// Adds what `text`, the file `path` of the crate `home`, declares and binds.
    fn read(&self, text: &str, path: &str, home: &str, sources: &mut Sources) -> Result<()> {
        let code = code::code_of(text);
        let tests = code::test_items(&code)?;
        let kept = |at: usize| !tests.iter().any(|test| test.contains(&at));
        let language = if path.ends_with(".rs") {
            Language::Rust
        } else {
            Language::Wgsl
        };
        for c in self.constant.captures_iter(&code) {
            let value = (home.to_owned(), c[2].to_owned());
            sources
                .constants
                .entry(c[1].to_owned())
                .or_default()
                .push(value);
        }
        let (pattern, named) = match language {
            Language::Rust => (&self.rust, 2),
            Language::Wgsl => (&self.wgsl, 1),
        };
        for c in pattern.captures_iter(&code) {
            let whole = c.get(0).expect("the match");
            let open = whole.end() - 1;
            let body = &code[open + 1..code::group_end(&code, open) - 1];
            // A vertex's inputs and outputs are not in a buffer.
            let staged = body.contains("@location") || body.contains("@builtin");
            if !kept(whole.start()) || staged || (named == 2 && c[1].contains("packed")) {
                continue;
            }
            let Some(members) = self.members(body) else {
                continue;
            };
            let align = self.align.captures(&c[0]).filter(|_| named == 2);
            let align = align.map_or(1, |a| a[1].parse().unwrap_or(1));
            let name = c[named].to_owned();
            sources
                .structs
                .entry(name.clone())
                .or_default()
                .push(Declared {
                    language,
                    path: path.to_owned(),
                    home: home.to_owned(),
                    name,
                    members,
                    align,
                });
        }
        if language == Language::Wgsl {
            for c in self.bound.captures_iter(&code) {
                sources.bound.push(Bound {
                    path: path.to_owned(),
                    home: home.to_owned(),
                    name: c[2].to_owned(),
                    uniform: &c[1] == "uniform",
                });
            }
        }
        Ok(())
    }
}

impl Sources {
    /// The structs `name` of a language nearest to the file `path`: its own, its crate's, its
    /// repository's; with `any`, else everyone's.
    fn nearest(
        &self,
        language: Language,
        name: &str,
        at: (&str, &str),
        any: bool,
    ) -> Vec<&Declared> {
        let (path, home) = at;
        let all: Vec<&Declared> = self
            .structs
            .get(name)
            .into_iter()
            .flatten()
            .filter(|s| s.language == language)
            .collect();
        let tiers: [&dyn Fn(&Declared) -> bool; 4] = [
            &|s| s.path == path,
            &|s| s.home == home,
            &|s| repository(&s.home) == repository(home),
            &|_| any,
        ];
        tiers
            .iter()
            .map(|near| all.iter().copied().filter(|s| near(s)).collect::<Vec<_>>())
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    }

    /// The value of a constant expression in the crate `home`.
    fn number(&self, patterns: &Patterns, text: &str, home: &str, depth: u32) -> Option<u32> {
        if depth > 8 {
            return None;
        }
        let text = patterns.cast.replace_all(text, "");
        let mut unknown = false;
        let spelled = patterns.word.replace_all(&text, |c: &regex::Captures<'_>| {
            let word = &c[0];
            let digits = word.replace('_', "");
            let digits = ["usize", "u32", "u64", "i32", "u", "i"]
                .iter()
                .find_map(|end| digits.strip_suffix(end))
                .unwrap_or(&digits)
                .to_owned();
            if word.starts_with(|c: char| c.is_ascii_digit()) {
                let value = match digits.strip_prefix("0x") {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => digits.parse().ok(),
                };
                unknown |= value.is_none();
                return value.unwrap_or(0).to_string();
            }
            let name = word.rsplit("::").next().unwrap_or(word);
            let values = self.constants.get(name).map_or(&[][..], Vec::as_slice);
            let own = values.iter().find(|(at, _)| at == home);
            let near = || {
                values
                    .iter()
                    .find(|(at, _)| repository(at) == repository(home))
            };
            let value = own
                .or_else(near)
                .or(values.first())
                .and_then(|(at, value)| self.number(patterns, value, at, depth + 1));
            unknown |= value.is_none();
            value.unwrap_or(0).to_string()
        });
        (!unknown).then(|| sum(&spelled)).flatten()
    }

    /// The Rust struct of the shader's own repository that has the same members in the same
    /// places, whatever its name.
    fn alike(&self, patterns: &Patterns, shader: &Declared, uniform: bool) -> Option<&Declared> {
        let layout = self.layout(patterns, shader)?;
        let names = layout.members.iter().filter(|(n, _)| !n.starts_with('_'));
        let named = names.clone().count();
        self.structs
            .values()
            .flatten()
            .filter(|s| s.language == Language::Rust)
            .filter(|s| repository(&s.home) == repository(&shader.home))
            .filter_map(|s| {
                let other = self.layout(patterns, s)?;
                let shared = names.clone().filter(|m| other.members.contains(m)).count();
                let fits = shared * 2 >= named && shared > 0;
                (fits && difference(&layout, &other, uniform).is_none())
                    .then_some(((shared, s.home == shader.home), s))
            })
            .max_by_key(|(score, _)| *score)
            .map(|(_, s)| s)
    }

    /// The size and alignment of a member's type, of a struct in `at`.
    fn of_type(&self, patterns: &Patterns, ty: &str, of: &Declared) -> Option<(u32, u32)> {
        let ty = ty.trim();
        let of_struct = |name: &str| {
            let found = self.nearest(of.language, name, (&of.path, &of.home), true);
            let layout = self.layout(patterns, found.first()?)?;
            Some((layout.size, layout.align))
        };
        if of.language == Language::Rust {
            if let Some(array) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                let (element, count) = array.rsplit_once(';')?;
                let (size, align) = self.of_type(patterns, element, of)?;
                return Some((size * self.number(patterns, count, &of.home, 0)?, align));
            }
            let name = ty.rsplit("::").next()?;
            let known = RUST_TYPES.iter().find(|(known, ..)| *known == name);
            return known
                .map(|&(_, size, align)| (size, align))
                .or_else(|| of_struct(name));
        }
        let (kind, inner) = match ty.split_once('<') {
            Some((kind, inner)) => (kind.trim(), inner.strip_suffix('>')?.trim()),
            None => (ty, ""),
        };
        let vector = |count: u32, scalar: u32| {
            let align = scalar * if count == 2 { 2 } else { 4 };
            (count * scalar, align)
        };
        if let Some(short) = kind.strip_prefix("vec") {
            let count = short.chars().next()?.to_digit(10)?;
            let half = inner == "f16" || short.ends_with('h');
            return Some(vector(count, if half { 2 } else { 4 }));
        }
        if let Some(sides) = kind.strip_prefix("mat") {
            let mut sides = sides.chars().filter_map(|c| c.to_digit(10));
            let (columns, rows) = (sides.next()?, sides.next()?);
            let (size, align) = vector(rows, 4);
            return Some((columns * size.next_multiple_of(align), align));
        }
        match kind {
            "u32" | "i32" | "f32" | "atomic" => Some((4, 4)),
            "array" => {
                let parts = split(inner);
                let (size, align) = self.of_type(patterns, parts.first()?, of)?;
                // An array without a length is as long as its buffer.
                let count = parts
                    .get(1)
                    .map_or(Some(0), |n| self.number(patterns, n, &of.home, 0))?;
                Some((size.next_multiple_of(align) * count, align))
            }
            name => of_struct(name),
        }
    }

    /// Where a struct's members are; `None` when a type or a length cannot be read.
    fn layout(&self, patterns: &Patterns, of: &Declared) -> Option<Layout> {
        let (mut end, mut most, mut members) = (0u32, of.align, Vec::new());
        for member in &of.members {
            let (size, align) = self.of_type(patterns, &member.ty, of)?;
            let align = member.align.unwrap_or(align);
            let at = end.next_multiple_of(align);
            members.push((member.name.clone(), at));
            end = at + member.size.unwrap_or(size);
            most = most.max(align);
        }
        Some(Layout {
            members,
            size: end.next_multiple_of(most),
            align: most,
        })
    }
}

/// The value of a sum of products of whole numbers.
fn sum(text: &str) -> Option<u32> {
    let text: String = text.split_whitespace().collect();
    let (value, rest) = shifted(&text)?;
    rest.is_empty().then_some(value)
}

fn shifted(text: &str) -> Option<(u32, &str)> {
    let (mut value, mut rest) = added(text)?;
    while let Some(next) = rest.strip_prefix("<<") {
        let (by, after) = added(next)?;
        (value, rest) = (value.checked_shl(by)?, after);
    }
    Some((value, rest))
}

fn added(text: &str) -> Option<(u32, &str)> {
    let (mut value, mut rest) = multiplied(text)?;
    while let Some(sign) = rest.chars().next().filter(|c| "+-".contains(*c)) {
        let (by, after) = multiplied(&rest[1..])?;
        let next = if sign == '+' {
            value.checked_add(by)
        } else {
            value.checked_sub(by)
        };
        (value, rest) = (next?, after);
    }
    Some((value, rest))
}

fn multiplied(text: &str) -> Option<(u32, &str)> {
    let (mut value, mut rest) = factor(text)?;
    while let Some(sign) = rest.chars().next().filter(|c| "*/".contains(*c)) {
        let (by, after) = factor(&rest[1..])?;
        let next = if sign == '*' {
            value.checked_mul(by)
        } else {
            value.checked_div(by)
        };
        (value, rest) = (next?, after);
    }
    Some((value, rest))
}

fn factor(text: &str) -> Option<(u32, &str)> {
    if let Some(inner) = text.strip_prefix('(') {
        let (value, rest) = shifted(inner)?;
        return Some((value, rest.strip_prefix(')')?));
    }
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// How a shader's struct differs from its Rust one; `None` when they agree.
fn difference(shader: &Layout, rust: &Layout, uniform: bool) -> Option<String> {
    // Padding has a name of its own on each side.
    for (name, at) in shader.members.iter().filter(|(n, _)| !n.starts_with('_')) {
        let same = rust.members.iter().find(|(other, _)| other == name);
        if let Some((_, other)) = same.filter(|(_, other)| other != at) {
            return Some(format!("`{name}` is at {at} in WGSL and {other} in Rust"));
        }
    }
    // A uniform's buffer may end in padding the shader does not name.
    let fits = shader.size == rust.size || (uniform && shader.size < rust.size);
    (!fits).then(|| format!("{} bytes in WGSL and {} in Rust", shader.size, rust.size))
}

/// File and WGSL struct, and the Rust struct it is compared with (`-` for none).
type Listed = BTreeMap<(String, String), String>;

fn listed(text: &str) -> Result<Listed> {
    text.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let parts: Vec<&str> = line.split('|').map(str::trim).collect();
            let [path, name, rust] = parts[..] else {
                return Err(
                    format!("{LIST}: not `file | WGSL struct | Rust struct`: {line}").into(),
                );
            };
            Ok(((path.to_owned(), name.to_owned()), rust.to_owned()))
        })
        .collect()
}

fn list(rows: &Listed) -> String {
    let lines = rows
        .iter()
        .map(|((path, name), rust)| format!("{path} | {name} | {rust}\n"));
    HEADER.to_owned() + &lines.collect::<String>()
}

/// What the check of every bound struct found.
#[derive(Default)]
struct Found {
    /// How many structs agree with their Rust ones.
    agree: usize,
    errors: Vec<String>,
    /// The lines of the list that are still needed.
    needed: Listed,
}

fn check(patterns: &Patterns, sources: &Sources, allowed: &Listed, first: bool) -> Found {
    // Each declaration once, a uniform only when nothing binds it as storage.
    let mut bound: BTreeMap<(&str, &str), (&Declared, bool)> = BTreeMap::new();
    for b in &sources.bound {
        for s in sources.nearest(Language::Wgsl, &b.name, (&b.path, &b.home), true) {
            let entry = bound.entry((&s.path, &s.name)).or_insert((s, true));
            entry.1 &= b.uniform;
        }
    }
    let mut found = Found::default();
    let mut agreeing: BTreeSet<(&str, &str)> = BTreeSet::new();
    for (shader, uniform) in bound.values() {
        let at = (shader.path.as_str(), shader.home.as_str());
        let key = (shader.path.clone(), shader.name.clone());
        let line = allowed.get(&key);
        let candidates: Vec<&Declared> = match line.map(String::as_str) {
            Some("-") => Vec::new(),
            Some(rust) => sources.nearest(Language::Rust, rust, at, true),
            None => counterpart_names(&shader.name)
                .iter()
                .map(|name| sources.nearest(Language::Rust, name, at, false))
                .find(|found| !found.is_empty())
                .unwrap_or_default(),
        };
        let layout = sources.layout(patterns, shader);
        let mut wrong = None;
        for rust in &candidates {
            wrong = match (&layout, sources.layout(patterns, rust)) {
                (Some(layout), Some(other)) => difference(layout, &other, *uniform),
                _ => Some("a type or a length this check cannot read".to_owned()),
            }
            .map(|why| (why, *rust));
            if wrong.is_none() {
                break;
            }
        }
        if let Some(line) = line {
            found.needed.insert(key, line.clone());
        }
        match wrong {
            None if !candidates.is_empty() => {
                agreeing.insert(at);
                found.agree += 1;
            }
            None if line.is_some_and(|line| line == "-") => {}
            _ if first => {
                let key = (shader.path.clone(), shader.name.clone());
                let alike = sources.alike(patterns, shader, *uniform);
                let rust = alike.map_or("-", |rust| &rust.name);
                found.needed.insert(key, rust.to_owned());
            }
            None => {
                let alike = sources.alike(patterns, shader, *uniform);
                let hint = alike.map_or(String::new(), |rust| {
                    format!("; `{}` of {} has its layout", rust.name, rust.path)
                });
                found.errors.push(format!(
                    "{}: `{}` is read from a buffer and no Rust struct stands for it{hint}",
                    shader.path, shader.name
                ));
            }
            Some((why, rust)) => found.errors.push(format!(
                "{}: `{}` is not `{}` of {}: {why}",
                shader.path, shader.name, rust.name, rust.path
            )),
        }
    }
    found
}

fn sources(root: &Path, patterns: &Patterns) -> Result<Sources> {
    let enter = |dir: &Path| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        // The interface library's shaders are its own repository's, laid out by its own types.
        let interface = dir == root.join("crates/ui");
        !name.starts_with('.') && !interface && !SKIPPED.contains(&name.as_ref())
    };
    let mut homes: BTreeMap<std::path::PathBuf, String> = BTreeMap::new();
    let mut found = Sources::default();
    for tree in ["crates", "plugins"] {
        for file in disk::files(&root.join(tree), &enter)? {
            let path = disk::relative(&file, root).unwrap_or_default();
            let name = path.rsplit('/').next().unwrap_or(&path);
            let test = name.contains("_test") || name.starts_with("test");
            if test || !(path.ends_with(".rs") || path.ends_with(".wgsl")) {
                continue;
            }
            let dir = file.parent().unwrap_or(root).to_path_buf();
            let home = homes.entry(dir.clone()).or_insert_with(|| {
                let of = dir
                    .ancestors()
                    .find(|d| disk::exists(&d.join("Cargo.toml")))
                    .unwrap_or(root);
                disk::relative(of, root).unwrap_or_default()
            });
            patterns.read(&disk::read(&file)?, &path, home, &mut found)?;
        }
    }
    Ok(found)
}

pub fn run(root: &Path, update: bool) -> Result<bool> {
    let patterns = Patterns::new()?;
    let sources = sources(root, &patterns)?;
    let list_path = root.join(LIST);
    let first = update && !disk::exists(&list_path);
    let allowed = if first {
        Listed::new()
    } else {
        listed(&disk::read(&list_path)?)?
    };
    let mut found = check(&patterns, &sources, &allowed, first);
    if update {
        disk::write(&list_path, &list(&found.needed))?;
    } else {
        for (path, name) in allowed.keys().filter(|k| !found.needed.contains_key(k)) {
            found.errors.push(format!(
                "{LIST}: nothing binds `{name}` of {path} any more: run `cargo repo-check shaders --update`"
            ));
        }
    }
    let alone = found.needed.values().filter(|rust| *rust == "-").count();
    println!(
        "shaders: {} structs agree with their Rust ones, {alone} have none, {} errors",
        found.agree,
        found.errors.len()
    );
    for error in &found.errors {
        println!("error: {error}");
    }
    Ok(found.errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the check says of a crate with this Rust and this WGSL.
    fn errors(rust: &str, wgsl: &str, list: &str) -> Vec<String> {
        let patterns = Patterns::new().unwrap();
        let mut sources = Sources::default();
        for (path, text) in [("a/src/lib.rs", rust), ("a/shaders/a.wgsl", wgsl)] {
            patterns.read(text, path, "a", &mut sources).unwrap();
        }
        check(&patterns, &sources, &listed(list).unwrap(), false).errors
    }

    const RUST: &str = "const SIDES: usize = 2 * 3;
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuRow { pub at: [f32; 3], pub reach: f32, sides: [Vec4; SIDES], pub count: u32, _pad: [u32; 3] }";

    #[test]
    fn a_struct_with_its_rust_layout_passes() {
        let wgsl = "const SIDES = 6u;
struct Row { at: vec3<f32>, reach: f32, sides: array<vec4<f32>, SIDES>, count: u32, }
@group(0) @binding(0) var<storage, read> rows: array<Row>;";
        assert_eq!(errors(RUST, wgsl, ""), Vec::<String>::new());
    }

    #[test]
    fn a_moved_member_and_another_size_fail() {
        let moved =
            "struct Row { reach: f32, at: vec3<f32>, sides: array<vec4<f32>, 6>, count: u32 }
var<uniform> row: Row;";
        let short =
            "struct Row { at: vec3<f32>, reach: f32, sides: array<vec4<f32>, 7>, count: u32 }
var<uniform> row: Row;";
        for (wgsl, why) in [(moved, "`reach` is at 0"), (short, "`count` is at 128")] {
            let found = errors(RUST, wgsl, "");
            assert!(found.len() == 1 && found[0].contains(why), "{found:?}");
        }
        // Three words a row in Rust are not the four of a `vec3` row.
        let found = errors(
            "#[repr(C)] struct P { at: [f32; 3] }",
            "struct P { at: vec3<f32> } var<storage, read_write> p: array<P>;",
            "",
        );
        assert!(found[0].contains("16 bytes in WGSL and 12"), "{found:?}");
    }

    #[test]
    fn indirect_arguments_are_wgpu_s() {
        let wgsl = "struct Draw { n: atomic<u32>, copies: u32, first: u32, base: i32, from: u32 }
var<storage, read_write> draws: array<Draw>;";
        let rust = "#[repr(C)] struct Holder { args: wgpu::util::DrawIndexedIndirectArgs }";
        assert_eq!(
            errors(rust, wgsl, "a/shaders/a.wgsl | Draw | Holder"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_struct_with_no_rust_one_is_listed() {
        let wgsl = "struct Scratch { a: u32 } var<storage, read_write> s: array<Scratch>;";
        assert!(errors("", wgsl, "")[0].contains("no Rust struct"));
        assert_eq!(
            errors("", wgsl, "a/shaders/a.wgsl | Scratch | -"),
            Vec::<String>::new()
        );
        // What no buffer holds needs none.
        assert!(errors("", "struct Hit { t: f32 }", "").is_empty());
    }

    #[test]
    fn lengths_are_worked_out() {
        assert_eq!(sum("2 * (3 + 4) - 1"), Some(13));
        assert_eq!(sum("1 << 4"), Some(16));
        assert_eq!(sum("2 +"), None);
    }

    #[test]
    fn the_list_reads_back_what_it_wrote() {
        let rows = Listed::from([(("a".to_owned(), "B".to_owned()), "-".to_owned())]);
        assert_eq!(listed(&list(&rows)).unwrap(), rows);
    }
}
