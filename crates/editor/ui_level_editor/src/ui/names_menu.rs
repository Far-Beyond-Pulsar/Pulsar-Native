//! A button that opens a menu of names to choose from, for fields that hold the
//! names of things, such as layers.

use std::collections::BTreeSet;
use std::rc::Rc;

use engine_backend::scene::level_streaming::layers::names_in;
use gpui::{prelude::*, *};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::menu::popup_menu::{PopupMenuExt as _, PopupMenuItem};
use ui::{IconName, Sizable as _};

/// One line of the menu.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Name {
    pub name: String,
    pub chosen: bool,
    /// Something there is has the name.
    pub known: bool,
}

/// The `known` names and the `chosen` ones, in order. An empty one is none.
pub(crate) fn listed<'a>(
    known: &'a BTreeSet<String>,
    chosen: impl IntoIterator<Item = &'a str>,
) -> Vec<Name> {
    let chosen = chosen.into_iter().map(str::trim);
    let chosen: BTreeSet<&str> = chosen.filter(|name| !name.is_empty()).collect();
    let mut all = chosen.clone();
    all.extend(known.iter().map(String::as_str));
    all.into_iter()
        .map(|name| Name {
            name: name.to_owned(),
            chosen: chosen.contains(name),
            known: known.contains(name),
        })
        .collect()
}

/// `text` with `name` added, or taken out if it was there.
pub(crate) fn turned(text: &str, name: &str) -> String {
    let mut names: Vec<&str> = names_in(text).collect();
    let before = names.len();
    names.retain(|it| *it != name);
    if names.len() == before {
        names.push(name);
    }
    names.join(", ")
}

/// The button. `names` is asked each time the menu opens, `choose` is told of
/// the name that is clicked.
pub(crate) fn names_button(
    id: impl Into<SharedString>,
    names: impl Fn() -> Vec<Name> + 'static,
    choose: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let choose = Rc::new(choose);
    Button::new(id.into())
        .icon(IconName::ChevronDown)
        .xsmall()
        .ghost()
        .tooltip(t!("LevelEditor.Layers.Choose").into_owned())
        .popup_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
            let names = names();
            let menu = menu.max_h(px(320.0)).scrollable();
            if names.is_empty() {
                return menu.label(t!("LevelEditor.Layers.None").into_owned());
            }
            names.into_iter().fold(menu, |menu, it| {
                let label = match it.known {
                    true => it.name.clone(),
                    false => t!("LevelEditor.Layers.Unused", name = it.name).into_owned(),
                };
                let choose = choose.clone();
                let item = PopupMenuItem::new(label).checked(it.chosen);
                menu.item(item.on_click(move |_, window, cx| choose(&it.name, window, cx)))
            })
        })
}

#[cfg(test)]
mod tests {
    // Explicit imports: `super::*` would pull in gpui's own `test` macro.
    use super::{listed, turned};

    #[test]
    fn a_name_is_added_once_and_taken_out_again() {
        assert_eq!(turned("", "Burnt"), "Burnt");
        assert_eq!(turned("Night ,, Snow", "Burnt"), "Night, Snow, Burnt");
        assert_eq!(turned("Night, Burnt, Snow", "Burnt"), "Night, Snow");
        assert_eq!(turned("Burnt", "burnt"), "Burnt, burnt", "case counts");
    }

    #[test]
    fn a_name_that_nothing_has_is_listed_and_marked() {
        let known = ["Burnt".to_owned(), "Snow".to_owned()].into();
        let lines = listed(&known, ["Brunt", "Snow"]);
        let lines: Vec<_> = lines
            .iter()
            .map(|it| (it.name.as_str(), it.chosen, it.known))
            .collect();
        assert_eq!(
            lines,
            [
                ("Brunt", true, false),
                ("Burnt", false, true),
                ("Snow", true, true)
            ]
        );
    }

    #[test]
    fn an_object_without_a_layer_chooses_none() {
        assert!(listed(&Default::default(), [""]).is_empty());
        let lines = listed(&["Old".to_owned()].into(), [" Old "]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].chosen && lines[0].known);
    }
}
