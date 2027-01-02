//! Just enough of Rust's syntax: comments and literals blanked, and where brackets and items end.

use std::ops::Range;

use regex::Regex;

use crate::Result;

/// Where the comments and the string and character literals of a text are.
fn tokens(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let bytes = text.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let start = i;
            i = if bytes[i..].starts_with(b"/*") {
                block_comment_end(bytes, i)
            } else if starts_token(bytes, i) {
                // A lifetime, or an unfinished literal: one character of code.
                token_end(text, i).unwrap_or(i + 1)
            } else {
                i + 1
            };
            if i > start + 1 {
                return Some((start, i));
            }
        }
        None
    })
}

fn blank(out: &mut [u8]) {
    for byte in out {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// The text with comments, strings and character literals blanked; every other byte keeps its
/// place, newlines included.
pub fn code_of(text: &str) -> String {
    let mut out = text.as_bytes().to_vec();
    for (start, end) in tokens(text) {
        blank(&mut out[start..end]);
    }
    // Whole literals and comments were blanked, so no character is left half written.
    String::from_utf8_lossy(&out).into_owned()
}

/// The comments of a text, block comments whole: where each starts, and what it says.
pub fn comments(text: &str) -> impl Iterator<Item = (usize, &str)> {
    tokens(text)
        .filter(|&(start, _)| text.as_bytes()[start] == b'/')
        .map(|(start, end)| (start, &text[start..end]))
}

/// The plain string literals of a text: where each is, and what is between its quotes.
pub fn strings(text: &str) -> impl Iterator<Item = (usize, &str)> {
    tokens(text)
        .filter(|&(start, _)| text.as_bytes()[start] == b'"')
        .map(|(start, end)| (start, &text[start + 1..end - 1]))
}

/// Where the `#[cfg(test)]` and `#[cfg(doctest)]` items of `code` ([`code_of`]) are.
pub fn test_items(code: &str) -> Result<Vec<Range<usize>>> {
    let test = Regex::new(r"#\s*\[\s*cfg\s*\(\s*(?:(?:doc)?test\b|all\s*\(\s*test\b)")?;
    let (mut items, mut from) = (Vec::new(), 0);
    while let Some(found) = test.find_at(code, from) {
        from = attributed_end(code, found.start()).max(found.end());
        items.push(found.start()..from);
    }
    Ok(items)
}

/// The end of the item whose attributes start at `at`.
pub fn attributed_end(code: &str, mut at: usize) -> usize {
    while code[at..].starts_with('#') {
        at = group_end(code, at + code[at..].find('[').unwrap_or(0));
        at = code.len() - code[at..].trim_start().len();
    }
    item_end(code, at)
}

fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// Whether a comment or literal may start at `at`.
fn starts_token(bytes: &[u8], at: usize) -> bool {
    let rest = &bytes[at..];
    if rest.starts_with(b"//") || matches!(rest[0], b'"' | b'\'') {
        return true;
    }
    let prefixed = match rest {
        [b'b' | b'c', b'"' | b'\'', ..] => true,
        _ => raw_string_hashes(rest).is_some(),
    };
    prefixed && (at == 0 || !word_byte(bytes[at - 1]))
}

/// For `r"`, `br#"` and so on: the prefix's length and its number of `#`.
fn raw_string_hashes(rest: &[u8]) -> Option<(usize, usize)> {
    let lead = usize::from(matches!(rest.first(), Some(b'b' | b'c')));
    if rest.get(lead) != Some(&b'r') {
        return None;
    }
    let hashes = rest[lead + 1..].iter().take_while(|&&b| b == b'#').count();
    (rest.get(lead + 1 + hashes) == Some(&b'"')).then_some((lead + 2 + hashes, hashes))
}

fn block_comment_end(bytes: &[u8], at: usize) -> usize {
    let (mut depth, mut i) = (1, at + 2);
    while i < bytes.len() && depth > 0 {
        if bytes[i..].starts_with(b"/*") {
            (depth, i) = (depth + 1, i + 2);
        } else if bytes[i..].starts_with(b"*/") {
            (depth, i) = (depth - 1, i + 2);
        } else {
            i += 1;
        }
    }
    i
}

/// The end of the line comment or literal at `at`, `None` when nothing complete starts there.
fn token_end(text: &str, at: usize) -> Option<usize> {
    let rest = &text.as_bytes()[at..];
    if rest.starts_with(b"//") {
        return Some(text[at..].find('\n').map_or(text.len(), |n| at + n));
    }
    if let Some((open, hashes)) = raw_string_hashes(rest) {
        let close = format!("\"{}", "#".repeat(hashes));
        return text[at + open..]
            .find(&close)
            .map(|n| at + open + n + close.len());
    }
    let prefix = usize::from(matches!(rest.first(), Some(b'b' | b'c')));
    match rest.get(prefix)? {
        b'"' => string_end(text.as_bytes(), at + prefix + 1),
        b'\'' if rest[0] != b'c' => char_end(text, at + prefix + 1),
        _ => None,
    }
}

fn string_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    None
}

/// The end of a character literal whose content starts at `at`.
fn char_end(text: &str, at: usize) -> Option<usize> {
    let mut chars = text[at..].chars();
    let first = chars.next()?;
    let end = match first {
        '\'' | '\n' => return None,
        '\\' => {
            let escaped = chars.next()?;
            let after = at + 1 + escaped.len_utf8();
            match escaped {
                '\n' => return None,
                'x' => after + 2,
                'u' => after + text.get(after..)?.find('}')? + 1,
                _ => after,
            }
        }
        _ => at + first.len_utf8(),
    };
    (text.as_bytes().get(end) == Some(&b'\'')).then_some(end + 1)
}

fn closing(open: u8) -> Option<u8> {
    match open {
        b'(' => Some(b')'),
        b'[' => Some(b']'),
        b'{' => Some(b'}'),
        _ => None,
    }
}

/// The position after the bracket that closes the one at `at`.
pub fn group_end(code: &str, at: usize) -> usize {
    let mut stack = Vec::new();
    for (i, &c) in code.as_bytes().iter().enumerate().skip(at) {
        if let Some(close) = closing(c) {
            stack.push(close);
        } else if stack.last() == Some(&c) {
            stack.pop();
            if stack.is_empty() {
                return i + 1;
            }
        }
    }
    code.len()
}

/// The end of the item, statement, field or argument starting at `at`: its `;` or `,`, its
/// closing brace, or the end of the block it is in.
pub fn item_end(code: &str, mut at: usize) -> usize {
    let bytes = code.as_bytes();
    while at < bytes.len() {
        let c = bytes[at];
        if closing(c).is_some() {
            at = group_end(code, at);
            // `let x = match y { .. }.z();` goes on; an item does not.
            let rest = code[at..].trim_start();
            let goes_on = rest.starts_with(['.', '?', ';']) || starts_with_word(rest, "else");
            if c == b'{' && !goes_on {
                return at;
            }
            continue;
        }
        if b";,)]}".contains(&c) {
            return at;
        }
        at += 1;
    }
    at
}

fn starts_with_word(text: &str, word: &str) -> bool {
    text.strip_prefix(word)
        .is_some_and(|rest| !rest.bytes().next().is_some_and(word_byte))
}
