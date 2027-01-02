//! The language of a code-editor document: a plugin's grammar when it brings
//! one, else Mockaco's built-in language for the file extension.
//!
//! All grammars of the enabled plugins are loaded into one
//! [`TextMateGrammars`], because a grammar can include another. A grammar is
//! read once per registry snapshot and its [`HostLanguage`] is kept, since
//! [`Language::Host`] needs a `&'static`. When a plugin is turned on or off the
//! registry changes and the set is built again.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use mockaco_gpui::Language;
use mockaco_language::{BracketPair, HostLanguage, LanguageConfig, TextMateGrammars};
use pulsar_language::{Grammar, LanguageRegistry};
use serde::Deserialize;

/// One language of the host: its id, extensions, comment markers and brackets,
/// and the highlighter of its grammar.
struct GrammarSet {
    languages: HashMap<&'static str, &'static HostLanguage>,
}

impl GrammarSet {
    fn new(registry: &LanguageRegistry) -> Self {
        let grammars = match TextMateGrammars::new() {
            Ok(grammars) => Arc::new(grammars),
            Err(error) => {
                tracing::error!(%error, "could not start the grammar highlighter");
                return Self {
                    languages: HashMap::new(),
                };
            }
        };
        let mut loaded = HashSet::new();
        for grammar in registry.grammars() {
            if let Err(error) = grammars.add(grammar.language, grammar.source) {
                report(grammar, "grammar", &error);
            } else {
                loaded.insert(grammar.language);
            }
        }
        // Check only after every grammar is in: one may include another
        // loaded after it.
        let mut languages = HashMap::new();
        for grammar in registry.grammars() {
            if !loaded.contains(grammar.language) {
                continue;
            }
            if let Err(error) = grammars.provider(grammar.language) {
                report(grammar, "grammar", &error);
                continue;
            }
            let config = language_config(grammar, registry);
            let host = Box::leak(Box::new(HostLanguage::textmate(
                config,
                grammars.clone(),
                grammar.language,
            )));
            languages.insert(grammar.language, &*host);
        }
        Self { languages }
    }

    fn language_of(&self, registry: &LanguageRegistry, path: &Path) -> Language {
        let Some(language) = registry.for_path(path) else {
            return Language::from_path(path);
        };
        match self.languages.get(language.id) {
            Some(host) => Language::Host(host),
            None => Language::from_path(path),
        }
    }
}

struct Cached {
    registry: Arc<LanguageRegistry>,
    grammars: GrammarSet,
}

// Keyed by the registry snapshot's `Arc`: a plugin turned on or off makes a
// new snapshot, so the grammars are built again then and only then.
static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// The language for `path`: the enabled plugin's grammar when one colours its
/// language, else Mockaco's built-in language for its extension.
pub fn language_for(path: &Path) -> Language {
    let registry = LanguageRegistry::current();
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    let stale = cache
        .as_ref()
        .is_none_or(|cached| !Arc::ptr_eq(&cached.registry, &registry));
    if stale {
        *cache = Some(Cached {
            registry: registry.clone(),
            grammars: GrammarSet::new(&registry),
        });
    }
    cache
        .as_ref()
        .expect("the grammar set was just built")
        .grammars
        .language_of(&registry, path)
}

fn language_config(grammar: &Grammar, registry: &LanguageRegistry) -> LanguageConfig {
    let mut config = LanguageConfig::new(grammar.language);
    if let Some(language) = registry.by_id(grammar.language) {
        for extension in language.file_extensions {
            config = config.extension(*extension);
        }
    }
    let Some(source) = grammar.configuration else {
        return config;
    };
    let parsed: LanguageConfiguration =
        match serde_json::from_slice(&irosashi::jsonc_to_json(source.as_bytes())) {
            Ok(parsed) => parsed,
            Err(error) => {
                report(grammar, "configuration", &error);
                return config;
            }
        };
    if let Some(line) = parsed.comments.line_comment {
        config = config.line_comment(line);
    }
    if let Some([open, close]) = parsed.comments.block_comment {
        config = config.block_comment(open, close);
    }
    if let Some(brackets) = parsed.brackets {
        config.brackets = brackets
            .iter()
            .filter_map(|pair| {
                Some(BracketPair::new(
                    pair[0].chars().next()?,
                    pair[1].chars().next()?,
                ))
            })
            .collect();
    }
    config
}

#[derive(Default, Deserialize)]
struct LanguageConfiguration {
    #[serde(default)]
    comments: Comments,
    brackets: Option<Vec<[String; 2]>>,
}

#[derive(Default, Deserialize)]
struct Comments {
    #[serde(rename = "lineComment")]
    line_comment: Option<String>,
    #[serde(rename = "blockComment")]
    block_comment: Option<[String; 2]>,
}

// A plugin's broken grammar or configuration is reported once, not on every
// file opened.
static REPORTED: Mutex<Option<HashSet<(&'static str, &'static str, &'static str)>>> =
    Mutex::new(None);

fn report(grammar: &Grammar, what: &'static str, error: &dyn std::fmt::Display) {
    let fresh = {
        let mut reported = REPORTED.lock().unwrap_or_else(|poison| poison.into_inner());
        reported
            .get_or_insert_with(HashSet::new)
            .insert((grammar.origin, grammar.language, what))
    };
    if fresh {
        let fallback = if what == "grammar" {
            "the built-in language"
        } else {
            "the default brackets and comment markers"
        };
        tracing::warn!(
            plugin = grammar.origin,
            language = grammar.language,
            error = %error,
            "the plugin's {what} could not be read; using {fallback}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_language::Language as PluginLanguage;

    const ORIGIN: &str = concat!("engine:", env!("CARGO_PKG_NAME"));

    const fn language(id: &'static str, extensions: &'static [&'static str]) -> PluginLanguage {
        PluginLanguage {
            origin: ORIGIN,
            id,
            display_name: id,
            file_extensions: extensions,
            language_ids: &[],
            highlight_id: "",
            class_markers: &[],
            config_files: &[],
            compiler: None,
            server: None,
        }
    }
    const GOOD: PluginLanguage = language("grammar-good", &["grammargood"]);
    const BROKEN: PluginLanguage = language("grammar-broken", &["grammarbroken"]);
    const GOOD_GRAMMAR: Grammar = Grammar {
        origin: ORIGIN,
        language: "grammar-good",
        source: r#"{ "scopeName": "source.good", "patterns": [] }"#,
        configuration: Some(r##"{ "comments": { "lineComment": "#" } } // a comment"##),
    };
    const BROKEN_GRAMMAR: Grammar = Grammar {
        origin: ORIGIN,
        language: "grammar-broken",
        source: "{ not json",
        configuration: None,
    };
    pulsar_plugins::inventory::submit! { GOOD }
    pulsar_plugins::inventory::submit! { BROKEN }
    pulsar_plugins::inventory::submit! { GOOD_GRAMMAR }
    pulsar_plugins::inventory::submit! { BROKEN_GRAMMAR }

    #[test]
    fn a_plugins_grammar_is_used_and_a_broken_one_is_not() {
        let Language::Host(host) = language_for(Path::new("a.grammargood")) else {
            panic!("the plugin's grammar is used");
        };
        assert_eq!(host.config.line_comment.as_deref(), Some("#"));
        for path in ["a.grammarbroken", "a.rs"] {
            assert_eq!(language_for(Path::new(path)), Language::from_path(path));
        }
    }
}
