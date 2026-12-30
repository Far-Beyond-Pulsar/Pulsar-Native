//! A translation file: the texts of a game in one language.
//!
//! ```json
//! {
//!   "$name": "Deutsch",
//!   "Play": "Spielen",
//!   "menu": { "quit": "Beenden" },
//!   "%{count} coins": { "one": "%{count} Münze", "other": "%{count} Münzen" }
//! }
//! ```
//!
//! A nested object is a group, joined to its texts with a dot (`menu.quit`).
//! One that has an `other` text and nothing but plural forms is one text that
//! comes with a number.

use std::collections::HashMap;

use intl_pluralrules::{PluralCategory, PluralRuleType, PluralRules};
use serde_json::{Map, Value};
use unic_langid::LanguageIdentifier;

/// The key that holds what a language calls itself.
pub const NAME_KEY: &str = "$name";

const FORMS: [(&str, PluralCategory); 6] = [
    ("zero", PluralCategory::ZERO),
    ("one", PluralCategory::ONE),
    ("two", PluralCategory::TWO),
    ("few", PluralCategory::FEW),
    ("many", PluralCategory::MANY),
    ("other", PluralCategory::OTHER),
];

/// One text of a [`Table`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Text {
    One(String),
    /// By [`FORMS`]; the last one is always there.
    Plural(Box<[Option<String>; 6]>),
}

/// The texts of one translation file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    name: Option<String>,
    texts: HashMap<String, Text>,
}

/// The plural forms in `object`, when that is what it is.
fn plural(object: &Map<String, Value>) -> Option<Text> {
    if !object.get("other").is_some_and(Value::is_string) {
        return None;
    }
    let mut forms: [Option<String>; 6] = Default::default();
    for (key, value) in object {
        let form = FORMS.iter().position(|(name, _)| name == key)?;
        forms[form] = Some(value.as_str()?.to_owned());
    }
    Some(Text::Plural(Box::new(forms)))
}

impl Table {
    /// Read a translation file. The error says what is wrong and where.
    pub fn parse(json: &str) -> Result<Self, String> {
        let json = json.strip_prefix('\u{feff}').unwrap_or(json);
        let value: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
        let Value::Object(object) = value else {
            return Err("the file is not an object of texts".to_owned());
        };
        let mut table = Self::default();
        table.take(&object, "")?;
        Ok(table)
    }

    fn take(&mut self, object: &Map<String, Value>, group: &str) -> Result<(), String> {
        for (key, value) in object {
            if group.is_empty() && key == NAME_KEY {
                self.name = value.as_str().map(str::to_owned);
                continue;
            }
            let key = if group.is_empty() {
                key.clone()
            } else {
                format!("{group}.{key}")
            };
            let text = match value {
                // A text nobody has translated yet, as translation tools
                // write it.
                Value::String(text) if text.is_empty() => continue,
                Value::Null => continue,
                Value::String(text) => Text::One(text.clone()),
                Value::Object(inner) => match plural(inner) {
                    Some(text) => text,
                    None => {
                        self.take(inner, &key)?;
                        continue;
                    }
                },
                _ => return Err(format!("`{key}` is neither a text nor a group of texts")),
            };
            if self.texts.insert(key.clone(), text).is_some() {
                return Err(format!("`{key}` is there twice"));
            }
        }
        Ok(())
    }

    /// What the language calls itself (`$name`).
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn len(&self) -> usize {
        self.texts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }

    /// The text `key` stands for; of a text with plural forms, the general one.
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.texts.get(key)? {
            Text::One(text) => Some(text),
            Text::Plural(forms) => forms[5].as_deref(),
        }
    }

    /// The form of `key` that goes with `count` by `rules`.
    pub fn counted(&self, key: &str, count: i64, rules: &Plurals) -> Option<&str> {
        match self.texts.get(key)? {
            Text::One(text) => Some(text),
            Text::Plural(forms) => forms[rules.form(count)].as_deref().or(forms[5].as_deref()),
        }
    }

    /// Every text, plural forms one by one, in no order.
    pub fn all(&self) -> impl Iterator<Item = &str> {
        self.texts.values().flat_map(|text| {
            let (one, forms) = match text {
                Text::One(text) => (Some(text.as_str()), None),
                Text::Plural(forms) => (None, Some(forms.iter().flatten().map(String::as_str))),
            };
            one.into_iter().chain(forms.into_iter().flatten())
        })
    }
}

/// Which plural form a number takes in a language.
pub struct Plurals(Option<PluralRules>);

impl Plurals {
    /// The rules of the language `code`. One without rules of its own has
    /// `one` and `other`, as English does.
    pub fn of(code: &str) -> Self {
        let rules = |code: &str| {
            let language: LanguageIdentifier = code.parse().ok()?;
            PluralRules::create(language, PluralRuleType::CARDINAL).ok()
        };
        // Portuguese of Portugal has rules of its own; most regions do not.
        Self(rules(code).or_else(|| rules(&crate::code::primary(code))))
    }

    fn form(&self, count: i64) -> usize {
        let category = match &self.0 {
            Some(rules) => rules
                .select(count.unsigned_abs())
                .unwrap_or(PluralCategory::OTHER),
            None if count.unsigned_abs() == 1 => PluralCategory::ONE,
            None => PluralCategory::OTHER,
        };
        FORMS
            .iter()
            .position(|(_, form)| *form == category)
            .unwrap_or(5)
    }
}

impl std::fmt::Debug for Plurals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Plurals").field(&self.0.is_some()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_texts_groups_and_plural_forms() {
        let table = Table::parse(
            r#"{ "$name": "Deutsch", "Play": "Spielen", "Later": "",
                 "menu": { "quit": "Beenden", "deep": { "er": "Tiefer" } },
                 "coins": { "one": "eine", "other": "viele" },
                 "eye": { "other": "anderes", "left": "links" } }"#,
        )
        .unwrap();
        assert_eq!(table.name(), Some("Deutsch"));
        assert_eq!(table.text("Play"), Some("Spielen"));
        assert_eq!(table.text("menu.quit"), Some("Beenden"));
        assert_eq!(table.text("menu.deep.er"), Some("Tiefer"));
        assert_eq!(table.text("Later"), None, "not translated yet");
        assert_eq!(table.text("$name"), None);
        assert_eq!(table.text("coins"), Some("viele"));
        assert_eq!(
            table.text("eye.left"),
            Some("links"),
            "a group that happens to have `other`"
        );
        let mut all: Vec<_> = table.all().collect();
        all.sort_unstable();
        assert_eq!(
            all,
            [
                "Beenden", "Spielen", "Tiefer", "anderes", "eine", "links", "viele"
            ]
        );
    }

    #[test]
    fn a_broken_file_says_what_is_wrong() {
        assert!(Table::parse("{").is_err());
        assert!(Table::parse("[]").is_err());
        assert!(Table::parse(r#"{"a": 1}"#).unwrap_err().contains("`a`"));
        assert!(
            Table::parse(r#"{"a": {"b": "1"}, "a.b": "2"}"#)
                .unwrap_err()
                .contains("twice")
        );
    }

    #[test]
    fn each_language_counts_its_own_way() {
        let forms = |code: &str, counts: &[i64]| -> Vec<&str> {
            let rules = Plurals::of(code);
            counts.iter().map(|n| FORMS[rules.form(*n)].0).collect()
        };
        assert_eq!(
            forms("en", &[0, 1, 2, -1]),
            ["other", "one", "other", "one"]
        );
        assert_eq!(forms("fr", &[0, 1, 2]), ["one", "one", "other"]);
        assert_eq!(forms("ja", &[1, 5]), ["other", "other"]);
        assert_eq!(
            forms("ru", &[1, 3, 5, 11, 21]),
            ["one", "few", "many", "many", "one"]
        );
        assert_eq!(
            forms("ar-EG", &[0, 1, 2, 3, 11, 100]),
            ["zero", "one", "two", "few", "many", "other"]
        );
        assert_eq!(forms("zh-Hans", &[1]), ["other"]);
        assert_eq!(forms("tlh", &[1, 2]), ["one", "other"], "made up");
    }

    #[test]
    fn a_form_a_file_leaves_out_is_the_general_one() {
        let table = Table::parse(r#"{"n": {"one": "a", "other": "b"}, "m": "c"}"#).unwrap();
        let rules = Plurals::of("ru");
        assert_eq!(table.counted("n", 1, &rules), Some("a"));
        assert_eq!(table.counted("n", 3, &rules), Some("b"));
        assert_eq!(table.counted("m", 3, &rules), Some("c"));
        assert_eq!(table.counted("x", 3, &rules), None);
    }
}
