//! The language being shown, with those it falls back to.

use crate::table::Plurals;
use crate::{Files, Table, code};

/// A language's own texts and, for what they lack, those of the languages
/// after it: the same language more generally, then the source language.
#[derive(Debug, Default)]
pub struct Language {
    revision: u64,
    code: String,
    /// The first to be asked first.
    tables: Vec<(Table, Plurals)>,
}

impl Language {
    /// `code` from `files`, for a game written in `source`. A file that cannot
    /// be read is reported and left out.
    pub(crate) fn load(files: &Files, code: &str, source: &str, revision: u64) -> Self {
        let mut chain: Vec<&str> = Vec::new();
        for wanted in [code, source] {
            let mut add = |found: &str| {
                let file = files.codes().iter().find(|have| code::same(have, found));
                if let Some(file) = file.filter(|file| !chain.contains(&file.as_str())) {
                    chain.push(file);
                }
            };
            add(wanted);
            // `zh-Hant-TW`, `zh-Hant`; not `zh`, which is in another script.
            let mut rest = wanted;
            while let Some((shorter, _)) = rest.rsplit_once(['-', '_']) {
                rest = shorter;
                if code::reads(wanted, rest) {
                    add(rest);
                }
            }
        }
        let tables = chain
            .into_iter()
            .filter_map(|code| match files.read(code) {
                Ok(table) => Some((table, Plurals::of(code))),
                Err(error) => {
                    tracing::error!("{error}; the texts of this language are missing");
                    None
                }
            })
            .collect();
        Self {
            revision,
            code: code.to_owned(),
            tables,
        }
    }

    /// Moves with each change of a world's language; never the same for two
    /// languages of one world.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn revise(&mut self, revision: u64) {
        self.revision = revision;
    }

    /// The language's code; empty while nothing chose one.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Whether there is nothing to look up: every text is shown as it is.
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// `text` in this language, or as it is when no file has it.
    pub fn translate<'a>(&'a self, text: &'a str) -> &'a str {
        self.find(text).unwrap_or(text)
    }

    /// [`translate`](Self::translate), or `None` when no file has `text`.
    pub fn find(&self, text: &str) -> Option<&str> {
        if text.is_empty() {
            return None;
        }
        self.tables.iter().find_map(|(table, _)| table.text(text))
    }

    /// `text` in this language, in the form that goes with `count`, and with
    /// `%{count}` filled in.
    pub fn translate_count(&self, text: &str, count: i64) -> String {
        let found = self
            .tables
            .iter()
            .find_map(|(table, plurals)| table.counted(text, count, plurals));
        fill(found.unwrap_or(text), "count", &count.to_string())
    }
}

/// `text` with every `%{name}` replaced by `value`.
pub fn fill(text: &str, name: &str, value: &str) -> String {
    text.replace(&format!("%{{{name}}}"), value)
}
