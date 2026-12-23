//! A sentence an editor can show in its own language: its translation key, its
//! English text and the values that fill it.
//!
//! What a game also compiles keeps the plain English ([`Message::english`]).
//! An editor translates the key and fills the same values
//! ([`Message::shown`]), when the text is shown, so a language switch applies
//! to what was said before it.

/// A value of a [`Message`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    /// Shown as it is (a name, a path, a number).
    Text(String),
    /// A part of the sentence that is itself translated.
    Message(Box<Message>),
}

/// See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Message {
    /// The key of the sentence in the locale files of whoever says it.
    pub key: &'static str,
    /// The English sentence, with `%{name}` for each value. The English
    /// locale file holds the same text.
    pub template: &'static str,
    pub values: Vec<(&'static str, Value)>,
}

impl Message {
    pub fn new(key: &'static str, template: &'static str) -> Self {
        Self {
            key,
            template,
            values: Vec::new(),
        }
    }

    /// Fill `%{name}` with `value`.
    pub fn with(mut self, name: &'static str, value: impl ToString) -> Self {
        self.values.push((name, Value::Text(value.to_string())));
        self
    }

    /// Fill `%{name}` with a part that is translated too.
    pub fn with_part(mut self, name: &'static str, part: Message) -> Self {
        self.values.push((name, Value::Message(Box::new(part))));
        self
    }

    /// The sentence in English.
    pub fn english(&self) -> String {
        self.fill(self.template, &Message::english)
    }

    /// The sentence with `template` giving each key's text in the language
    /// shown.
    pub fn shown(&self, template: &dyn Fn(&str) -> String) -> String {
        self.fill(&template(self.key), &|part| part.shown(template))
    }

    fn fill(&self, template: &str, part: &dyn Fn(&Message) -> String) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        // One pass, so a value holding `%{..}` is not filled again.
        while let Some(at) = rest.find("%{") {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let Some(end) = rest.find('}') else { break };
            match self.values.iter().find(|(name, _)| *name == &rest[2..end]) {
                Some((_, Value::Text(text))) => out.push_str(text),
                Some((_, Value::Message(inner))) => out.push_str(&part(inner)),
                None => out.push_str(&rest[..=end]),
            }
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Message {
        Message::new("Test.Outer", "`%{name}` is %{what}")
            .with("name", "%{what}")
            .with_part("what", Message::new("Test.Inner", "missing"))
    }

    #[test]
    fn the_english_text_fills_its_values_once() {
        assert_eq!(message().english(), "`%{what}` is missing");
    }

    #[test]
    fn a_translation_fills_the_same_values_and_translates_the_parts() {
        let german = |key: &str| match key {
            "Test.Outer" => "`%{name}`: %{what}".to_owned(),
            _ => "fehlt".to_owned(),
        };
        assert_eq!(message().shown(&german), "`%{what}`: fehlt");
    }
}
