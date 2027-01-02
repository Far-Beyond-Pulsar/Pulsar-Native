//! What the window lists: one entry per action with its live bindings, and the
//! search and filters over them. No GPUI here either.

use super::overrides::{self, Binding, Entry, Override};
use super::registry::{self, ActionInfo};

#[derive(Clone, Debug, PartialEq)]
pub struct BindingView {
    pub binding: Binding,
    /// Added by the user's file rather than shipped.
    pub user: bool,
    /// Another action's later binding of the same keys and context takes it.
    pub shadowed_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionEntry {
    pub info: ActionInfo,
    pub bindings: Vec<BindingView>,
    /// The user changed something about this action.
    pub customized: bool,
    /// One of its bindings never fires because another action took its keys.
    pub conflicted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Customized,
    Unbound,
    Conflicts,
}

impl Filter {
    pub const ALL: [Filter; 4] = [
        Filter::All,
        Filter::Customized,
        Filter::Unbound,
        Filter::Conflicts,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Customized => "Changed",
            Filter::Unbound => "Unbound",
            Filter::Conflicts => "Conflicts",
        }
    }
}

/// Entries for `actions`, from the defaults and the user's overrides.
pub fn build_entries(
    actions: &[ActionInfo],
    defaults: &[Entry],
    user: &[Override],
) -> Vec<ActionEntry> {
    let live = overrides::effective_with(defaults, user);
    let shadows = overrides::shadowed_by(&live);
    actions
        .iter()
        .map(|info| {
            let bindings: Vec<BindingView> = live
                .iter()
                .enumerate()
                .filter(|(_, binding)| binding.action == info.name)
                .map(|(ix, binding)| BindingView {
                    user: user.iter().any(|o| {
                        o.action.as_deref() == Some(binding.action.as_str())
                            && o.keystrokes == binding.keystrokes
                            && o.context == binding.context
                    }),
                    shadowed_by: shadows[ix].map(|later| live[later].action.clone()),
                    binding: binding.clone(),
                })
                .collect();
            ActionEntry {
                customized: overrides::is_customized(defaults, user, &info.name),
                conflicted: bindings.iter().any(|b| b.shadowed_by.is_some()),
                bindings,
                info: info.clone(),
            }
        })
        .collect()
}

/// A query word such as `ctrl+s` or `alt-left` as a keystroke; `None` for a
/// word of text, which is any word without a modifier in front.
fn chord(word: &str) -> Option<String> {
    const MODIFIERS: [&str; 8] = [
        "ctrl",
        "alt",
        "shift",
        "cmd",
        "super",
        "win",
        "fn",
        "secondary",
    ];
    let mut rest = word;
    let mut stroke = String::new();
    while let Some((modifier, after)) = MODIFIERS.iter().find_map(|modifier| {
        let after = rest.strip_prefix(modifier)?.strip_prefix(['+', '-'])?;
        Some((modifier, after))
    }) {
        stroke.push_str(modifier);
        stroke.push('-');
        rest = after;
    }
    if stroke.is_empty() || rest.is_empty() {
        return None;
    }
    stroke.push_str(rest);
    registry::normalize_keystrokes(&stroke).ok()
}

/// Whether `keystrokes` holds the `wanted` strokes, whole and in that order.
fn has_chord(keystrokes: &str, wanted: &[String]) -> bool {
    let strokes: Vec<String> = keystrokes
        .split_whitespace()
        .map(|stroke| registry::normalize_keystrokes(stroke).unwrap_or_else(|_| stroke.to_owned()))
        .collect();
    strokes.windows(wanted.len()).any(|window| window == wanted)
}

/// Whether `entry` passes the filter and the search. Words of the query with a
/// modifier (`ctrl+s`) are keys: one binding must have those strokes, in that
/// order. Every other word must appear somewhere in the action's names,
/// description or keystrokes.
pub fn matches(entry: &ActionEntry, query: &str, filter: Filter) -> bool {
    let filter_ok = match filter {
        Filter::All => true,
        Filter::Customized => entry.customized,
        Filter::Unbound => entry.bindings.is_empty(),
        Filter::Conflicts => entry.conflicted,
    };
    if !filter_ok {
        return false;
    }
    let mut haystack = format!(
        "{} {} {} {}",
        entry.info.title,
        entry.info.namespace,
        entry.info.name,
        entry.info.doc.as_deref().unwrap_or("")
    );
    for view in &entry.bindings {
        haystack.push(' ');
        haystack.push_str(&view.binding.keystrokes);
        haystack.push(' ');
        haystack.push_str(&view.binding.keystrokes.replace('-', " "));
    }
    let haystack = haystack.to_lowercase();
    let query = query.to_lowercase();
    let mut strokes = Vec::new();
    let mut words = Vec::new();
    for word in query.split_whitespace() {
        match chord(word) {
            Some(stroke) => strokes.push(stroke),
            None => words.push(word.replace('+', " ")),
        }
    }
    let keys_ok = strokes.is_empty()
        || entry
            .bindings
            .iter()
            .any(|view| has_chord(&view.binding.keystrokes, &strokes));
    keys_ok
        && words
            .iter()
            .all(|word| word.split_whitespace().all(|part| haystack.contains(part)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str) -> ActionInfo {
        let (namespace, title) = super::super::registry::describe_name(name);
        ActionInfo {
            name: name.to_owned(),
            namespace,
            title,
            doc: None,
            bindable: true,
        }
    }

    fn entries(user: &[Override]) -> Vec<ActionEntry> {
        let defaults = [
            Entry::Bind(Binding::new("app::ToggleFileManager", "ctrl-space", None)),
            Entry::Bind(Binding::new("app::GoBack", "alt-left", None)),
        ];
        build_entries(
            &[
                info("app::ToggleFileManager"),
                info("app::GoBack"),
                info("app::Unused"),
            ],
            &defaults,
            user,
        )
    }

    #[test]
    fn entries_list_live_bindings_and_flag_customised_actions() {
        let user = vec![Override {
            keystrokes: "ctrl-space".into(),
            action: None,
            context: None,
            params: None,
        }];
        let list = entries(&user);
        assert!(list[0].bindings.is_empty());
        assert!(list[0].customized);
        assert_eq!(list[1].bindings.len(), 1);
        assert!(!list[1].customized);
        assert!(!list[1].bindings[0].user);
        assert!(list[2].bindings.is_empty());
        assert!(!list[2].customized);
    }

    #[test]
    fn a_taken_binding_is_flagged_on_the_action_that_lost_it() {
        let user = vec![Override {
            keystrokes: "alt-left".into(),
            action: Some("app::Unused".into()),
            context: None,
            params: None,
        }];
        let list = entries(&user);
        assert!(list[1].conflicted);
        assert_eq!(
            list[1].bindings[0].shadowed_by.as_deref(),
            Some("app::Unused")
        );
        assert!(list[2].bindings[0].user);
        assert!(!list[2].conflicted);
    }

    #[test]
    fn filters_select_by_state() {
        let list = entries(&[]);
        let names = |filter| -> Vec<&str> {
            list.iter()
                .filter(|e| matches(e, "", filter))
                .map(|e| e.info.title.as_str())
                .collect()
        };
        assert_eq!(names(Filter::All).len(), 3);
        assert_eq!(names(Filter::Unbound), vec!["Unused"]);
        assert!(names(Filter::Customized).is_empty());
        assert!(names(Filter::Conflicts).is_empty());
    }

    #[test]
    fn search_matches_titles_namespaces_and_keys() {
        let list = entries(&[]);
        let hits = |query: &str| -> Vec<&str> {
            list.iter()
                .filter(|e| matches(e, query, Filter::All))
                .map(|e| e.info.title.as_str())
                .collect()
        };
        assert_eq!(hits("toggle file"), vec!["Toggle File Manager"]);
        assert_eq!(hits("APP").len(), 3);
        assert_eq!(hits("ctrl+space"), vec!["Toggle File Manager"]);
        assert_eq!(hits("alt left"), vec!["Go Back"]);
        assert!(hits("nothing like this").is_empty());
    }

    #[test]
    fn a_chord_query_matches_whole_strokes() {
        let defaults = [
            Entry::Bind(Binding::new("app::Save", "ctrl-s", None)),
            Entry::Bind(Binding::new("app::SaveAll", "ctrl-k ctrl-s", None)),
            // Has "ctrl" and an "s" in its name and keys, but not ctrl-s.
            Entry::Bind(Binding::new("app::Paste", "ctrl-v", None)),
            Entry::Bind(Binding::new("app::SelectSame", "ctrl-shift-s", None)),
        ];
        let list = build_entries(
            &[
                info("app::Save"),
                info("app::SaveAll"),
                info("app::Paste"),
                info("app::SelectSame"),
            ],
            &defaults,
            &[],
        );
        let hits = |query: &str| -> Vec<&str> {
            list.iter()
                .filter(|e| matches(e, query, Filter::All))
                .map(|e| e.info.name.as_str())
                .collect()
        };
        assert_eq!(hits("ctrl+s"), vec!["app::Save", "app::SaveAll"]);
        assert_eq!(hits("Ctrl-S"), hits("ctrl+s"));
        assert_eq!(hits("ctrl+k ctrl+s"), vec!["app::SaveAll"]);
        assert!(hits("ctrl+s ctrl+k").is_empty());
        assert_eq!(hits("shift+ctrl+s"), vec!["app::SelectSame"]);
        assert_eq!(hits("all ctrl+s"), vec!["app::SaveAll"]);
        // Without a key it is still text.
        assert_eq!(hits("ctrl+").len(), 4);
    }
}
