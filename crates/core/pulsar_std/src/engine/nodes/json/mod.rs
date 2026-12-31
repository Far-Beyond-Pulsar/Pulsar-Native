//! JSON Nodes
//!
//! Nodes for JSON parsing, serialization, and manipulation in Pulsar blueprints.
//!
//! # Node Category: JSON
//!
//! JSON travels between nodes as text. A JSON text value is read as the text
//! itself, everything else as compact JSON, so an object that one node returns
//! can be given to the next.

use serde_json::Value;

use crate::blueprint;

/// A value as nodes pass it on: a text without its quotes, everything else as
/// JSON.
fn passed_on(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Read a JSON text.
/// # Inputs
/// - `json_str`: The JSON to read
/// # Returns
/// A JSON text value as plain text, everything else as compact JSON. Empty if it is not valid JSON.
/// # JSON Parse
/// Reads JSON: a quoted text becomes plain text, everything else compact JSON. Empty if it is not valid.
#[blueprint(type: crate::NodeTypes::pure, category: "JSON")]
pub fn json_parse(json_str: String) -> String {
    serde_json::from_str(&json_str)
        .map(|value| passed_on(&value))
        .unwrap_or_default()
}

/// Write a text as a JSON text value.
/// # Inputs
/// - `value`: The text to write
/// # Returns
/// The text in quotes, with special characters escaped.
/// # JSON Stringify
/// Writes a text as a JSON text value: in quotes, with special characters escaped.
#[blueprint(type: crate::NodeTypes::pure, category: "JSON")]
pub fn json_stringify(value: String) -> String {
    Value::String(value).to_string()
}

/// Get a value by key from a JSON object, or by position from a JSON list.
/// # Inputs
/// - `json_obj`: The JSON object or list
/// - `key`: The key to look up, or the position in a list, from 0
/// # Returns
/// A text as plain text, everything else as compact JSON. Empty if there is no such value.
/// # JSON Get
/// Gets a value by key from a JSON object, or by position from a list. Empty if there is none.
#[blueprint(type: crate::NodeTypes::pure, category: "JSON")]
pub fn json_get(json_obj: String, key: String) -> String {
    let Ok(json) = serde_json::from_str::<Value>(&json_obj) else {
        return String::new();
    };
    let value = match &json {
        Value::Array(items) => key.parse().ok().and_then(|at: usize| items.get(at)),
        other => other.get(&key),
    };
    value.map(passed_on).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(json: &str, key: &str) -> String {
        json_get(json.to_owned(), key.to_owned())
    }

    #[test]
    fn a_value_is_found_by_its_key() {
        let json =
            r#"{ "name": "Ann", "lives": 3, "bag": ["rope", { "gold": 1.5 }], "none": null }"#;
        assert_eq!(get(json, "name"), "Ann");
        assert_eq!(get(json, "lives"), "3");
        assert_eq!(get(json, "none"), "null");
        assert_eq!(get(json, "age"), "");
        let bag = get(json, "bag");
        assert_eq!(bag, r#"["rope",{"gold":1.5}]"#);
        assert_eq!(get(&bag, "0"), "rope");
        assert_eq!(get(&get(&bag, "1"), "gold"), "1.5");
        assert_eq!(get(&bag, "2"), "");
        assert_eq!(get("not json", "name"), "");
    }

    #[test]
    fn a_text_goes_to_json_and_back() {
        let text = "a \"b\"\n\\ ü";
        let json = json_stringify(text.to_owned());
        assert_eq!(json, r#""a \"b\"\n\\ ü""#);
        assert_eq!(json_parse(json), text);
        assert_eq!(json_parse(" [1, 2 ] ".to_owned()), "[1,2]");
        assert_eq!(json_parse("{".to_owned()), "");
    }
}
