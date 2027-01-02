//! Preparing a plugin's README for the Extensions page: links to show, images
//! to draw below the text, and nothing that loads from the web.
//!
//! `TextView::markdown` opens every link it draws through the system and loads
//! web images, so the Markdown source is edited before it reaches it, using
//! the byte positions `pulldown-cmark` (the parser `TextView` itself uses)
//! gives.

use std::collections::HashSet;
use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use pulsar_plugins::{IconFormat, PluginReadmeImage};

/// One piece of a README, drawn below the previous one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadmePart {
    /// Markdown text, with links and images made safe.
    Text(String),
    /// An image compiled in with the README.
    Image {
        format: IconFormat,
        bytes: &'static [u8],
    },
}

/// Prepare `markdown` for display. `repository` is the plugin's repository
/// address, when it has one in a GitHub form that relative links can point
/// into.
pub fn prepare_readme(
    markdown: &str,
    images: &[PluginReadmeImage],
    repository: Option<&str>,
) -> Vec<ReadmePart> {
    let standalone = standalone_images(markdown);
    let roots = parse_spans(markdown);
    let github = github_repository(repository);
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut cursor = 0;
    for node in roots {
        if node.range.start > cursor {
            text.push_str(&markdown[cursor..node.range.start]);
        }
        match render_node(
            markdown,
            &node,
            &standalone,
            images,
            github.as_deref(),
            true,
        ) {
            NodeResult::Text(changed) => text.push_str(&changed),
            NodeResult::Image { format, bytes } => {
                if !text.trim().is_empty() {
                    parts.push(ReadmePart::Text(std::mem::take(&mut text)));
                } else {
                    text.clear();
                }
                parts.push(ReadmePart::Image { format, bytes });
            }
        }
        cursor = node.range.end;
    }
    if cursor < markdown.len() {
        text.push_str(&markdown[cursor..]);
    }
    if !text.trim().is_empty() {
        parts.push(ReadmePart::Text(text));
    }
    parts
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH
}

#[derive(Debug)]
struct Span {
    range: Range<usize>,
    kind: SpanKind,
    label: Option<Range<usize>>,
    children: Vec<Span>,
}

#[derive(Debug)]
enum SpanKind {
    Link { dest: String },
    Image { dest: String },
    Html,
}

struct SpanBuilder {
    range: Range<usize>,
    kind: SpanKind,
    label_start: Option<usize>,
    label_end: Option<usize>,
    children: Vec<Span>,
}

fn touch_label(open: &mut [SpanBuilder], range: &Range<usize>) {
    if let Some(top) = open.last_mut() {
        top.label_start = Some(
            top.label_start
                .map_or(range.start, |start| start.min(range.start)),
        );
        top.label_end = Some(top.label_end.map_or(range.end, |end| end.max(range.end)));
    }
}

fn parse_spans(markdown: &str) -> Vec<Span> {
    let mut roots = Vec::new();
    let mut open: Vec<SpanBuilder> = Vec::new();
    for (event, range) in Parser::new_ext(markdown, options()).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                touch_label(&mut open, &range);
                open.push(SpanBuilder {
                    range,
                    kind: SpanKind::Link {
                        dest: dest_url.to_string(),
                    },
                    label_start: None,
                    label_end: None,
                    children: Vec::new(),
                });
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                touch_label(&mut open, &range);
                open.push(SpanBuilder {
                    range,
                    kind: SpanKind::Image {
                        dest: dest_url.to_string(),
                    },
                    label_start: None,
                    label_end: None,
                    children: Vec::new(),
                });
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some(done) = open.pop() {
                    let label = match (done.label_start, done.label_end) {
                        (Some(start), Some(end)) if start < end => Some(start..end),
                        _ => None,
                    };
                    let span = Span {
                        range: done.range,
                        kind: done.kind,
                        label,
                        children: done.children,
                    };
                    match open.last_mut() {
                        Some(parent) => parent.children.push(span),
                        None => roots.push(span),
                    }
                }
            }
            Event::Start(_) | Event::End(_) => touch_label(&mut open, &range),
            Event::Html(_) | Event::InlineHtml(_) => {
                touch_label(&mut open, &range);
                let span = Span {
                    range: range.clone(),
                    kind: SpanKind::Html,
                    label: None,
                    children: Vec::new(),
                };
                match open.last_mut() {
                    Some(parent) => parent.children.push(span),
                    None => roots.push(span),
                }
            }
            _ => touch_label(&mut open, &range),
        }
    }
    roots.sort_by_key(|span| span.range.start);
    roots
}

fn standalone_images(markdown: &str) -> HashSet<(usize, usize)> {
    let mut standalone = HashSet::new();
    for (event, range) in Parser::new_ext(markdown, options()).into_offset_iter() {
        if let Event::Start(Tag::Image { .. }) = event {
            if on_own_line(markdown, &range) {
                standalone.insert((range.start, range.end));
            }
        }
    }
    standalone
}

fn on_own_line(source: &str, range: &Range<usize>) -> bool {
    let line_start = source[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = source[range.end..]
        .find('\n')
        .map_or(source.len(), |at| range.end + at);
    source[line_start..range.start].trim().is_empty()
        && source[range.end..line_end].trim().is_empty()
}

enum NodeResult {
    Text(String),
    Image {
        format: IconFormat,
        bytes: &'static [u8],
    },
}

fn render_node(
    source: &str,
    node: &Span,
    standalone: &HashSet<(usize, usize)>,
    images: &[PluginReadmeImage],
    github: Option<&str>,
    allow_image: bool,
) -> NodeResult {
    match &node.kind {
        SpanKind::Html => NodeResult::Text(String::new()),
        SpanKind::Image { dest } => {
            if allow_image && standalone.contains(&(node.range.start, node.range.end)) {
                if let Some(image) = images.iter().find(|image| image.path == dest) {
                    return NodeResult::Image {
                        format: image.format,
                        bytes: image.bytes,
                    };
                }
            }
            let edits = child_edits(source, node, standalone, images, github);
            NodeResult::Text(label_text(source, node.label.as_ref(), &edits))
        }
        SpanKind::Link { dest } => {
            let edits = child_edits(source, node, standalone, images, github);
            if is_https(dest) {
                let text = apply_replacements(source, node.range.clone(), &edits);
                NodeResult::Text(text)
            } else {
                let label = label_text(source, node.label.as_ref(), &edits);
                if is_relative_link(dest) {
                    if let Some(github) = github {
                        let path = normalize_relative(dest);
                        return NodeResult::Text(format!("[{label}]({github}/blob/HEAD/{path})"));
                    }
                }
                NodeResult::Text(label)
            }
        }
    }
}

fn child_edits(
    source: &str,
    node: &Span,
    standalone: &HashSet<(usize, usize)>,
    images: &[PluginReadmeImage],
    github: Option<&str>,
) -> Vec<(Range<usize>, String)> {
    let mut edits: Vec<(Range<usize>, String)> = node
        .children
        .iter()
        .filter_map(
            |child| match render_node(source, child, standalone, images, github, false) {
                NodeResult::Text(text) => Some((child.range.clone(), text)),
                NodeResult::Image { .. } => None,
            },
        )
        .collect();
    edits.sort_by_key(|(range, _)| range.start);
    edits
}

fn label_text(
    source: &str,
    label: Option<&Range<usize>>,
    edits: &[(Range<usize>, String)],
) -> String {
    match label {
        Some(range) => apply_replacements(source, range.clone(), edits),
        None => String::new(),
    }
}

fn apply_replacements(
    source: &str,
    range: Range<usize>,
    replacements: &[(Range<usize>, String)],
) -> String {
    let mut out = String::new();
    let mut cursor = range.start;
    for (replace, text) in replacements {
        if replace.start < cursor || replace.end > range.end {
            continue;
        }
        out.push_str(&source[cursor..replace.start]);
        out.push_str(text);
        cursor = replace.end;
    }
    out.push_str(&source[cursor..range.end]);
    out
}

fn is_https(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !rest.contains(char::is_whitespace)
}

fn has_scheme(url: &str) -> bool {
    let before = url.split(['/', '?', '#']).next().unwrap_or(url);
    let Some((scheme, _)) = before.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn is_relative_link(url: &str) -> bool {
    !url.is_empty() && !url.starts_with("//") && !has_scheme(url)
}

fn normalize_relative(url: &str) -> &str {
    let mut path = url;
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    path.trim_start_matches('/')
}

fn github_repository(repository: Option<&str>) -> Option<String> {
    let repository = repository?.trim_end_matches('/');
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    let rest = repository.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("https://github.com/{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(parts: &[ReadmePart]) -> String {
        parts
            .iter()
            .filter_map(|part| match part {
                ReadmePart::Text(text) => Some(text.as_str()),
                ReadmePart::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn each_link_kind_is_kept_made_absolute_or_text() {
        let source = "\
[ok](https://example.com/a)

[docs](docs/setup.md)

[bad](http://example.com)

[local](file:///etc/passwd)

[other](ftp://example.com/x)

[anchor](./docs/#install)
";
        let parts = prepare_readme(source, &[], Some("https://github.com/acme/plugin"));
        let text = text_of(&parts);
        assert!(text.contains("[ok](https://example.com/a)"), "{text}");
        assert!(
            text.contains("[docs](https://github.com/acme/plugin/blob/HEAD/docs/setup.md)"),
            "{text}"
        );
        assert!(
            text.contains("[anchor](https://github.com/acme/plugin/blob/HEAD/docs/#install)"),
            "{text}"
        );
        assert!(!text.contains("http://example.com"), "{text}");
        assert!(!text.contains("file:///etc/passwd"), "{text}");
        assert!(!text.contains("ftp://example.com"), "{text}");
        assert!(text.contains("bad"), "{text}");
        assert!(text.contains("local"), "{text}");
        assert!(text.contains("other"), "{text}");

        let parts = prepare_readme("[docs](docs/setup.md) and https://example.com", &[], None);
        let text = text_of(&parts);
        assert!(text.contains("docs and https://example.com"), "{text}");
        assert!(!text.contains("docs/setup.md"), "{text}");
    }

    #[test]
    fn a_non_github_repository_leaves_relative_links_as_text() {
        for repository in [
            None,
            Some("https://gitlab.com/acme/plugin"),
            Some("http://github.com/acme/plugin"),
            Some("https://github.com/acme"),
            Some("https://github.com/acme/plugin/tree/main"),
        ] {
            let parts = prepare_readme("[docs](docs/setup.md)", &[], repository);
            let text = text_of(&parts);
            assert_eq!(text, "docs", "{repository:?}: {text}");
        }
    }

    #[test]
    fn a_web_image_becomes_its_alt_text_and_raw_html_is_removed() {
        let source = "\
![A picture](https://example.com/picture.png)

<b>bold</b> and <a href=\"https://example.com\">a link</a>

<div>
a block
</div>
";
        let parts = prepare_readme(source, &[], Some("https://github.com/acme/plugin"));
        let text = text_of(&parts);
        assert!(text.contains("A picture"), "{text}");
        assert!(!text.contains("example.com/picture.png"), "{text}");
        assert!(text.contains("bold"), "{text}");
        assert!(text.contains("a link"), "{text}");
        assert!(!text.contains("<b>"), "{text}");
        assert!(!text.contains("<div>"), "{text}");
        assert!(!text.contains("href"), "{text}");
    }

    #[test]
    fn a_relative_image_on_its_own_line_is_an_image_part() {
        static PNG: &[u8] = b"png-bytes";
        let images = [PluginReadmeImage {
            path: "docs/shot.png",
            format: IconFormat::Png,
            bytes: PNG,
        }];
        let source = "\
Before

![Shot](docs/shot.png)

After

Inline ![Web](https://example.com/web.png) text and ![Again](docs/shot.png)
";
        let parts = prepare_readme(source, &images, None);
        assert_eq!(parts.len(), 3, "{parts:?}");
        assert!(matches!(&parts[0], ReadmePart::Text(text) if text.contains("Before")));
        assert_eq!(
            parts[1],
            ReadmePart::Image {
                format: IconFormat::Png,
                bytes: PNG,
            }
        );
        let after = match &parts[2] {
            ReadmePart::Text(text) => text,
            _ => panic!("expected text after the image: {parts:?}"),
        };
        assert!(after.contains("After"), "{after}");
        assert!(after.contains("Inline Web text and Again"), "{after}");
        assert!(!after.contains("web.png"), "{after}");
        assert!(!after.contains("shot.png"), "{after}");
    }

    #[test]
    fn links_and_images_inside_lists_tables_and_code_blocks() {
        static PNG: &[u8] = b"png-bytes";
        let images = [PluginReadmeImage {
            path: "shot.png",
            format: IconFormat::Png,
            bytes: PNG,
        }];
        let source = "\
- [list](docs/list.md)
- ![list image](https://example.com/list.png)

| [table](docs/table.md) | ![web](https://example.com/table.png) |
|---|---|
| [bad](http://example.com) | x |

```md
[code](http://example.com)
![code image](https://example.com/code.png)
<b>html</b>
```

![Shot](shot.png)
";
        let parts = prepare_readme(source, &images, Some("https://github.com/acme/plugin"));
        let text = text_of(&parts);
        assert!(
            text.contains("[list](https://github.com/acme/plugin/blob/HEAD/docs/list.md)"),
            "{text}"
        );
        assert!(
            text.contains("[table](https://github.com/acme/plugin/blob/HEAD/docs/table.md)"),
            "{text}"
        );
        assert!(text.contains("list image"), "{text}");
        assert!(text.contains("web"), "{text}");
        assert!(text.contains("bad"), "{text}");
        assert!(!text.contains("example.com/list.png"), "{text}");
        assert!(!text.contains("example.com/table.png"), "{text}");
        // The code block stays exactly as written.
        assert!(text.contains("[code](http://example.com)"), "{text}");
        assert!(
            text.contains("![code image](https://example.com/code.png)"),
            "{text}"
        );
        assert!(text.contains("<b>html</b>"), "{text}");
        assert_eq!(
            parts
                .iter()
                .filter(|part| matches!(part, ReadmePart::Image { .. }))
                .count(),
            1,
            "{parts:?}"
        );
    }

    #[test]
    fn relative_images_without_compiled_bytes_become_alt_text() {
        let source = "\
![Unsupported format](animation.gif)

![Too large](huge.png)

![Missing file](absent.png)
";
        let parts = prepare_readme(source, &[], None);
        assert_eq!(
            text_of(&parts),
            "Unsupported format\n\nToo large\n\nMissing file\n",
            "{parts:?}"
        );
        for hidden in ["animation.gif", "huge.png", "absent.png"] {
            assert!(!text_of(&parts).contains(hidden), "{parts:?}");
        }
        assert!(!parts
            .iter()
            .any(|part| matches!(part, ReadmePart::Image { .. })));
    }

    #[test]
    fn a_relative_image_in_a_list_is_not_on_a_line_of_its_own() {
        static PNG: &[u8] = b"png-bytes";
        let images = [PluginReadmeImage {
            path: "shot.png",
            format: IconFormat::Png,
            bytes: PNG,
        }];
        let parts = prepare_readme("- ![Shot](shot.png)\n", &images, None);
        assert_eq!(text_of(&parts), "- Shot\n", "{parts:?}");
        assert!(!parts
            .iter()
            .any(|part| matches!(part, ReadmePart::Image { .. })));
    }
}
