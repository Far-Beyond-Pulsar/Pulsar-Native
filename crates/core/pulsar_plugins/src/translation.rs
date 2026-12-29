//! Translations of the static English text a plugin registers elsewhere:
//! settings titles and labels, property categories, node titles. Those are
//! plain strings in their registrations, also used as keys, so they stay
//! English there and are looked up here when they are shown, in the language
//! set then.
//!
//! A plugin with a `locales` folder keys its translations by the English text
//! and registers the lookup from its root `build`:
//!
//! ```ignore
//! rust_i18n::i18n!("locales", fallback = "en");
//! pulsar_plugins::translations!(p);
//! ```
//!
//! Text made from a number and words (`32 sounds`, a dropdown label built
//! with `format!`) needs no entry per number: it is also looked up with the
//! leading number as `%{v}` (`%{v} sounds`).

use crate::Contribution;

/// A plugin's lookup of its own static text.
pub struct Translations {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// `english` in the current language, or `None` to show it as written.
    pub translate: fn(english: &str) -> Option<String>,
}

impl Contribution for Translations {
    const CATEGORY: &'static str = "plugin.translations";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        "translations".to_string()
    }
}

crate::registration!(Translations);

/// `english` as the plugin whose root is `origin` translates it, or as it is.
pub fn translated_by(origin: &str, english: &str) -> String {
    first(
        move || {
            crate::registered::<Translations>()
                .filter(move |t| crate::same_package(t.origin, origin))
        },
        english,
    )
}

/// `english` as the first enabled plugin that has it translates it, or as it
/// is: for text whose registrant is not known where it is shown.
pub fn translated(english: &str) -> String {
    first(crate::registered::<Translations>, english)
}

/// `lookups` is called for each pass, so that no list of them is allocated
/// each time a label is drawn.
fn first<'a, I>(lookups: impl Fn() -> I, english: &str) -> String
where
    I: Iterator<Item = &'a Translations>,
{
    if english.is_empty() {
        return String::new();
    }
    let find = |key: &str| lookups().find_map(|t| (t.translate)(key));
    find(english)
        .or_else(|| numbered(english, find))
        .unwrap_or_else(|| english.to_string())
}

/// `32 sounds` as `find` has `%{v} sounds`, with the number put back.
fn numbered(english: &str, find: impl Fn(&str) -> Option<String>) -> Option<String> {
    let (number, words) = english.split_once(' ')?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(find(&format!("%{{v}} {words}"))?.replace("%{v}", number))
}

/// Register the calling crate's `locales` (loaded by `rust_i18n::i18n!` at its
/// root) as its [`Translations`], from the plugin root's `build`. The crate
/// needs `rust-i18n`.
#[macro_export]
// `crate::` is meant: the lookup is the calling crate's, generated at its root.
#[expect(clippy::crate_in_macro_def)]
macro_rules! translations {
    ($builder:expr) => {
        $builder.add($crate::Translations {
            origin: $builder.origin(),
            translate: |english| {
                crate::_rust_i18n_try_translate(&rust_i18n::locale(), english)
                    .map(|text| text.into_owned())
            },
        })
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn german(english: &str) -> Option<String> {
        match english {
            "Shadows" => Some("Schatten".to_string()),
            "%{v} sounds" => Some("%{v} Klänge".to_string()),
            _ => None,
        }
    }

    #[test]
    fn a_lookup_that_has_the_text_wins_and_the_rest_stays_as_written() {
        let lookups = [Translations {
            origin: "a",
            translate: german,
        }];
        assert_eq!(first(|| lookups.iter(), "Shadows"), "Schatten");
        assert_eq!(first(|| lookups.iter(), "Shape"), "Shape");
        assert_eq!(first(|| lookups.iter(), ""), "");
        assert_eq!(first(|| lookups.iter(), "32 sounds"), "32 Klänge");
        assert_eq!(first(|| lookups.iter(), "32 voices"), "32 voices");
        assert_eq!(first(|| lookups.iter(), "v2 sounds"), "v2 sounds");
        assert_eq!(first(|| lookups.iter(), " sounds"), " sounds");
    }
}
