//! The import options a format's importer offers, described as plain data:
//! the import window draws a control for each, the MCP tools list them, and
//! both check a value the same way ([`ImportField::check`]).

use std::fmt::Display;

use serde_json::Value;

/// One import option.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportField {
    /// The key it is stored under.
    pub key: String,
    pub label: String,
    /// What it does, for someone who has not used it.
    pub doc: String,
    /// The heading it stands under. Groups appear in order of first use.
    pub group: String,
    pub kind: FieldKind,
    /// In the stored form, as [`Self::check`] returns it.
    pub default: Value,
}

/// What an option holds. The bounds are inclusive.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Bool,
    Int {
        min: Option<i64>,
        max: Option<i64>,
        step: Option<i64>,
    },
    Float {
        min: Option<f64>,
        max: Option<f64>,
        step: Option<f64>,
    },
    /// One of several, stored by [`Choice::value`].
    Choice(Vec<Choice>),
    Text,
}

/// One possible value of a [`FieldKind::Choice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// An ordered set of [`ImportField`]s describing a loader's import options.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OptionsSchema {
    pub fields: Vec<ImportField>,
}

impl ImportField {
    /// `value` in its stored form (a choice by name, also when given by
    /// index), or why it is not allowed.
    pub fn check(&self, value: &Value) -> Result<Value, String> {
        let (checked, allowed) = match &self.kind {
            FieldKind::Bool => (value.as_bool().map(Value::from), "true or false".into()),
            FieldKind::Int { min, max, .. } => (
                whole(value)
                    .filter(|v| within(v, min, max))
                    .map(Value::from),
                format!("a whole number{}", range_text(min, max)),
            ),
            FieldKind::Float { min, max, .. } => (
                value
                    .as_f64()
                    .filter(|v| v.is_finite() && within(v, min, max))
                    .map(Value::from),
                format!("a number{}", range_text(min, max)),
            ),
            FieldKind::Choice(choices) => (
                choice(choices, value).map(|choice| choice.value.clone().into()),
                format!(
                    "one of {}",
                    choices
                        .iter()
                        .map(|choice| choice.value.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
            FieldKind::Text => (value.as_str().map(Value::from), "a text".into()),
        };
        checked.ok_or_else(|| format!("`{}` must be {allowed}, not {value}", self.key))
    }
}

fn whole(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let number = value.as_f64()?;
        (number.fract() == 0.0 && number.abs() < 2f64.powi(53)).then_some(number as i64)
    })
}

fn within<T: PartialOrd>(value: &T, min: &Option<T>, max: &Option<T>) -> bool {
    min.as_ref().is_none_or(|min| value >= min) && max.as_ref().is_none_or(|max| value <= max)
}

fn range_text<T: Display>(min: &Option<T>, max: &Option<T>) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!(" from {min} to {max}"),
        (Some(min), None) => format!(" of at least {min}"),
        (None, Some(max)) => format!(" of at most {max}"),
        (None, None) => String::new(),
    }
}

fn choice<'a>(choices: &'a [Choice], value: &Value) -> Option<&'a Choice> {
    match value.as_str() {
        Some(name) => choices.iter().find(|choice| choice.value == name),
        None => choices.get(usize::try_from(value.as_u64()?).ok()?),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn field(kind: FieldKind) -> ImportField {
        ImportField {
            key: "it".into(),
            label: String::new(),
            doc: String::new(),
            group: String::new(),
            kind,
            default: Value::Null,
        }
    }

    #[test]
    fn numbers_stay_in_their_range() {
        let scale = field(FieldKind::Float {
            min: Some(0.0001),
            max: Some(10000.0),
            step: None,
        });
        assert_eq!(scale.check(&json!(0.01)), Ok(json!(0.01)));
        assert_eq!(scale.check(&json!(2)), Ok(json!(2.0)));
        assert_eq!(
            scale.check(&json!(0)),
            Err("`it` must be a number from 0.0001 to 10000, not 0".into())
        );
        let count = field(FieldKind::Int {
            min: Some(1),
            max: None,
            step: None,
        });
        assert_eq!(count.check(&json!(3.0)), Ok(json!(3)));
        assert!(count.check(&json!(2.5)).is_err());
        assert!(count.check(&json!(0)).is_err());
    }

    #[test]
    fn a_choice_is_stored_by_name() {
        let choice = |value: &str| Choice {
            value: value.into(),
            label: value.to_uppercase(),
        };
        let field = field(FieldKind::Choice(vec![choice("opengl"), choice("directx")]));
        assert_eq!(field.check(&json!("directx")), Ok(json!("directx")));
        assert_eq!(field.check(&json!(1)), Ok(json!("directx")));
        assert_eq!(
            field.check(&json!("vulkan")),
            Err("`it` must be one of opengl, directx, not \"vulkan\"".into())
        );
        assert!(field.check(&json!(2)).is_err());
    }
}
