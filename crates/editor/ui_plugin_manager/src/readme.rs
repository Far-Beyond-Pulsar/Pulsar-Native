//! A plugin's README, made safe to draw on its page: nothing in it is loaded
//! from anywhere, and each link goes where it would on the repository's page.
//!
//! The text is cut into its top-level blocks, so a long README is one list row
//! per block and only those in sight are laid out.

use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

/// The blocks of `text`, a README at `path` in the plugin whose repository is
/// `repository`.
///
/// An image becomes its description and HTML is left out, so that drawing the
/// page contacts no server. A relative link goes to the file in a GitHub
/// repository. Without one, and for any address that is not a web or mail
/// address, the link is plain text.
pub fn blocks(text: &str, path: &str, repository: Option<&str>) -> Vec<String> {
    // As the renderer reads it (`ui::text`), so that it finds nothing this
    // does not.
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut root = Node::new(None, 0..text.len());
    let mut open = Vec::new();
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(tag) => open.push(Node::new(Some(Kind::Tag(tag)), range)),
            Event::End(_) => {
                if let Some(done) = open.pop() {
                    open.last_mut().unwrap_or(&mut root).children.push(done);
                }
            }
            event => {
                let kind = match event {
                    Event::Html(_) | Event::InlineHtml(_) => Some(Kind::Html),
                    Event::Text(text) | Event::Code(text) => Some(Kind::Text(text.into_string())),
                    _ => None,
                };
                open.last_mut()
                    .unwrap_or(&mut root)
                    .children
                    .push(Node::new(kind, range));
            }
        }
    }
    let base = Base::new(path, repository);
    root.children
        .iter()
        .map(|block| {
            // An indented block keeps its indentation.
            let line = text[..block.range.start].rfind('\n').map_or(0, |at| at + 1);
            let indent = &text[line..block.range.start];
            let indent = if indent.trim().is_empty() { indent } else { "" };
            format!("{indent}{}", block.write(text, &base).trim_end())
        })
        .filter(|block| !block.trim().is_empty())
        .collect()
}

enum Kind<'a> {
    Tag(Tag<'a>),
    Html,
    Text(String),
}

struct Node<'a> {
    kind: Option<Kind<'a>>,
    range: Range<usize>,
    children: Vec<Node<'a>>,
}

impl<'a> Node<'a> {
    fn new(kind: Option<Kind<'a>>, range: Range<usize>) -> Self {
        Self {
            kind,
            range,
            children: Vec::new(),
        }
    }

    /// The text of the node and those in it.
    fn plain(&self) -> String {
        match &self.kind {
            Some(Kind::Text(text)) => text.clone(),
            _ => self.children.iter().map(Node::plain).collect(),
        }
    }

    /// The source of the node, with what must change changed.
    fn write(&self, source: &str, base: &Base) -> String {
        match &self.kind {
            Some(Kind::Html | Kind::Tag(Tag::HtmlBlock)) => String::new(),
            Some(Kind::Tag(Tag::Image { .. })) => escape(&self.plain()),
            Some(Kind::Tag(Tag::Link {
                link_type,
                dest_url,
                ..
            })) => {
                let (Some(first), Some(last)) = (self.children.first(), self.children.last())
                else {
                    return String::new();
                };
                let inner = self.between(source, base, first.range.start..last.range.end);
                let target = (*link_type != LinkType::Email)
                    .then(|| base.resolve(dest_url))
                    .flatten();
                match target {
                    Some(url) => format!("[{inner}](<{url}>)"),
                    None => inner,
                }
            }
            _ => self.between(source, base, self.range.clone()),
        }
    }

    /// `source[range]`, with the children in it written.
    fn between(&self, source: &str, base: &Base, range: Range<usize>) -> String {
        let mut written = String::new();
        let mut at = range.start;
        for child in &self.children {
            if child.range.start < at || child.range.end > range.end {
                continue;
            }
            written.push_str(&source[at..child.range.start]);
            written.push_str(&child.write(source, base));
            at = child.range.end;
        }
        written.push_str(&source[at..range.end]);
        written
    }
}

/// `text` as Markdown that shows it.
fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if "\\`*_[]<>!|".contains(c) {
            escaped.push('\\');
        }
        escaped.push(if c == '\n' { ' ' } else { c });
    }
    escaped
}

/// Where the relative links of a README start.
struct Base {
    /// `owner/name` on GitHub, and the README's folder in it.
    github: Option<(String, Vec<String>)>,
}

impl Base {
    fn new(path: &str, repository: Option<&str>) -> Self {
        let mut folder: Vec<String> = path
            .split(['/', '\\'])
            .filter(|part| !part.is_empty() && *part != ".")
            .map(str::to_owned)
            .collect();
        folder.pop();
        let github = repository
            .and_then(pulsar_plugins::github_repository)
            .map(|(owner, name)| (format!("{owner}/{name}"), folder));
        Self { github }
    }

    /// The web or mail address `url` leads to, if it does.
    fn resolve(&self, url: &str) -> Option<String> {
        let encoded = |url: &str| {
            url.replace(' ', "%20")
                .replace('<', "%3C")
                .replace('>', "%3E")
        };
        let scheme = url
            .split_once(':')
            .map(|(scheme, _)| scheme)
            .filter(|scheme| !scheme.contains(['/', '?', '#']));
        if let Some(scheme) = scheme {
            let web = ["https", "http", "mailto"]
                .iter()
                .any(|known| scheme.eq_ignore_ascii_case(known));
            return web.then(|| encoded(url));
        }
        // A place in the page itself, or another host without a scheme.
        if url.starts_with('#') || url.starts_with("//") {
            return None;
        }
        let (repository, folder) = self.github.as_ref()?;
        let end = url.find(['?', '#']).unwrap_or(url.len());
        let (file, rest) = url.split_at(end);
        let mut parts: Vec<&str> = if file.starts_with('/') {
            Vec::new()
        } else {
            folder.iter().map(String::as_str).collect()
        };
        for part in file.split('/') {
            match part {
                "" | "." => {}
                // Above the repository there is nothing to link to.
                ".." => {
                    parts.pop()?;
                }
                part => parts.push(part),
            }
        }
        if parts.is_empty() {
            return None;
        }
        Some(encoded(&format!(
            "https://github.com/{repository}/blob/HEAD/{}{rest}",
            parts.join("/")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPOSITORY: Option<&str> = Some("https://github.com/x/y");

    fn one(text: &str) -> String {
        blocks(text, "docs/page.md", REPOSITORY).join("\n\n")
    }

    #[test]
    fn nothing_is_loaded_from_the_web() {
        for text in [
            "![a logo](https://example.com/a.png)",
            "[![a logo](https://img.shields.io/x.svg)](https://example.com)",
            "![a logo][l]\n\n[l]: https://example.com/a.png",
            "<p align=\"center\">\n  <img src=\"https://example.com/a.png\">\n</p>",
            "Text <img src=\"https://example.com/a.png\"> here",
            "| a |\n|---|\n| ![a logo](https://example.com/a.png) |",
            "> - ![a logo](https://example.com/a.png)",
        ] {
            let shown = one(text);
            for (event, _) in Parser::new_ext(&shown, Options::ENABLE_TABLES).into_offset_iter() {
                assert!(
                    !matches!(
                        event,
                        Event::Start(Tag::Image { .. } | Tag::HtmlBlock)
                            | Event::Html(_)
                            | Event::InlineHtml(_)
                    ),
                    "{text:?} became {shown:?}"
                );
            }
        }
        assert_eq!(one("![a logo](a.png)"), "a logo");
    }

    #[test]
    fn a_relative_link_goes_to_the_repository() {
        assert_eq!(
            one("[setup](setup.md#jjp) and [**up**](../LICENSE)"),
            "[setup](<https://github.com/x/y/blob/HEAD/docs/setup.md#jjp>) and \
             [**up**](<https://github.com/x/y/blob/HEAD/LICENSE>)"
        );
        assert_eq!(
            one("[web](https://example.com/a)"),
            "[web](<https://example.com/a>)"
        );
        for text in [
            "[a](#top)",
            "[a](file:///etc/passwd)",
            "[a](//example.com)",
            "[a](../../outside)",
        ] {
            assert_eq!(one(text), "a", "{text}");
        }
        assert_eq!(blocks("[a](b.md)", "README.md", None), ["a"]);
    }

    #[test]
    fn a_page_is_cut_into_its_blocks() {
        assert_eq!(
            blocks(
                "# Title\n\nA [ref].\n\n    code\n\n- one\n- two\n\n[ref]: https://example.com\n",
                "README.md",
                None
            ),
            [
                "# Title",
                "A [ref](<https://example.com>).",
                "    code",
                "- one\n- two"
            ]
        );
    }
}
