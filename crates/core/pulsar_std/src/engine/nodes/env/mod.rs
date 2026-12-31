//! Env Nodes
//!
//! Nodes for environment variable access in Pulsar blueprints.
//!
//! # Node Category: Env
//!
//! Provides utilities for getting, setting, and listing environment variables.

use crate::blueprint;

/// Get the value of an environment variable.
///
/// # Inputs
/// - `key`: The environment variable name
///
/// # Returns
/// The value of the environment variable, or empty string if not set.
///
/// # Env Get
/// Gets the value of an environment variable.
#[blueprint(type: crate::NodeTypes::pure, category: "Env")]
pub fn get_env(key: String) -> String {
    std::env::var(&key).unwrap_or_default()
}

/// Set an environment variable.
///
/// # Inputs
/// - `key`: The environment variable name
/// - `value`: The value to set
///
/// # Env Set
/// Sets an environment variable.
#[blueprint(type: crate::NodeTypes::fn_, category: "Env")]
pub fn set_env(key: String, value: String) {
    std::env::set_var(key, value);
}

/// List all environment variables.
///
/// # Returns
/// One line for each variable, in the order of their names: `NAME=value`.
///
/// # Env List
/// Lists all environment variables, one `NAME=value` to a line.
#[blueprint(type: crate::NodeTypes::pure, category: "Env")]
pub fn list_env() -> String {
    // `vars` panics at a variable that is not Unicode.
    let mut lines: Vec<String> = std::env::vars_os()
        .map(|(name, value)| format!("{}={}", name.to_string_lossy(), value.to_string_lossy()))
        .collect();
    lines.sort_unstable();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_has_the_variables_that_are_set() {
        let has = |line: &str| list_env().lines().any(|there| there == line);
        set_env("PULSAR_TEST_LIST_ENV".into(), "one".into());
        assert!(has("PULSAR_TEST_LIST_ENV=one"));
        set_env("PULSAR_TEST_LIST_ENV".into(), "two".into());
        assert!(has("PULSAR_TEST_LIST_ENV=two") && !has("PULSAR_TEST_LIST_ENV=one"));
    }
}
