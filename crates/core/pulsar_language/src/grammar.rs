//! TextMate grammars as plugin contributions.
//!
//! A [`Grammar`] is the text of a `.tmLanguage.json` file built into a plugin,
//! for one language id. It is a contribution of its own, so a plugin can colour
//! a language it does not register (the server of another plugin's language
//! keeps working), and a language can have colours and no server. A disabled
//! plugin's grammar is absent, like its languages
//! ([`LanguageRegistry::grammar`](crate::LanguageRegistry::grammar)).
//!
//! In a plugin's TOML file a `[languages]` table names its files:
//!
//! ```toml
//! [languages.json]
//! label = "JSON"
//! extensions = ["json"]
//! grammar = "grammars/JSON.tmLanguage.json"
//! configuration = "grammars/language-configuration.json"
//! ```
//!
//! [`grammar_files!`](crate::grammar_files) registers the grammars of a server's
//! file, and [`language_file!`](crate::language_file) the languages and
//! grammars of a file without a server. Both are given the files themselves,
//! because a path in a TOML file cannot be built in.

use std::collections::BTreeMap;

/// One language's grammar.
pub struct Grammar {
    /// The package that submitted it.
    pub origin: &'static str,
    /// The [`Language::id`](crate::Language::id) it colours.
    pub language: &'static str,
    /// The TextMate grammar (`.tmLanguage.json`).
    pub source: &'static str,
    /// VS Code's `language-configuration.json`: comment markers, brackets and
    /// folding rules, which a grammar does not contain.
    pub configuration: Option<&'static str>,
}

impl pulsar_plugins::Contribution for Grammar {
    const CATEGORY: &'static str = "grammar";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.language.to_string()
    }

    fn label(&self) -> String {
        format!("{} grammar", self.language)
    }
}

pulsar_plugins::registration!(Grammar);

/// The grammar of each language. Two plugins can bring one for the same
/// language; the one whose origin sorts first is used, whatever order they
/// were loaded in, and the others are reported.
pub(crate) fn by_language(
    grammars: impl IntoIterator<Item = &'static Grammar>,
) -> BTreeMap<&'static str, &'static Grammar> {
    let mut grammars: Vec<_> = grammars.into_iter().collect();
    grammars.sort_by_key(|grammar| (grammar.language, grammar.origin));
    let mut chosen = BTreeMap::new();
    for grammar in grammars {
        let used: &Grammar = chosen.entry(grammar.language).or_insert(grammar);
        if used.origin != grammar.origin {
            tracing::warn!(
                language = grammar.language,
                used = used.origin,
                ignored = grammar.origin,
                "two plugins bring a grammar for one language"
            );
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn grammar(origin: &'static str, language: &'static str) -> Grammar {
        Grammar {
            origin,
            language,
            source: "{}",
            configuration: None,
        }
    }

    static A: Grammar = grammar("a", "json");
    static B: Grammar = grammar("b", "json");
    static C: Grammar = grammar("c", "toml");

    #[test]
    fn one_grammar_per_language_whatever_the_load_order() {
        for order in [[&A, &B, &C], [&C, &B, &A]] {
            let chosen = by_language(order);
            assert_eq!(chosen.len(), 2);
            assert_eq!(chosen["json"].origin, "a");
            assert_eq!(chosen["toml"].origin, "c");
        }
    }
}
