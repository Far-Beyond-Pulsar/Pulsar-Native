//! The controls of the Game page (`utils::game`). Its asset pickers are the
//! shared searchable [`AssetPicker`] in a popover, with a None button.
//!
//! The default level offers the project's `.level` files; the game instance
//! offers the class folders that implement the Game Instance trait.

use std::path::Path;

use gpui::{
    px, AnyElement, AppContext as _, Context, Corner, Entity, IntoElement, ParentElement as _,
    SharedString, Styled, Subscription, Window,
};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    switch::Switch,
    v_flex, Disableable as _, Sizable as _,
};
use ui_common::asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery};

use super::SettingsScreen;
use crate::utils::game::{self, default_map, DefaultLevel, GameSettings};

/// A picker and the subscription that takes its choice.
pub struct GamePicker {
    picker: Entity<AssetPicker>,
    _subscription: Subscription,
}

/// The last component of a path, as a button label.
fn file_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// What the trigger button of the row `key` says.
fn label_of(settings: &GameSettings, key: &str) -> String {
    if key == game::GAME_INSTANCE {
        return settings
            .game_instance()
            .map_or_else(|| "None".to_owned(), file_name);
    }
    match settings.default_level(default_map().as_deref()) {
        DefaultLevel::Level(level) => file_name(&level),
        DefaultLevel::None => "None".to_owned(),
        DefaultLevel::Automatic(Some(level)) => format!("{} (default)", file_name(&level)),
        DefaultLevel::Automatic(None) => "None (no default level found)".to_owned(),
    }
}

impl SettingsScreen {
    fn game_picker(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<AssetPicker>> {
        if let Some(existing) = self.game_pickers.get(key) {
            return Some(existing.picker.clone());
        }
        let instance_classes = self.instance_classes.clone();
        let settings = self.game.as_ref()?;
        let root = settings.root().to_path_buf();
        let level = key == game::STARTUP_LEVEL || key == game::LEVELS;
        let selected = if key == game::LEVELS {
            String::new()
        } else if level {
            match settings.default_level(default_map().as_deref()) {
                DefaultLevel::Level(level) | DefaultLevel::Automatic(Some(level)) => level,
                _ => String::new(),
            }
        } else {
            settings.game_instance().unwrap_or_default().to_owned()
        };
        let (builtins, queries) = if level {
            // The editor's own `.level`, and every level kind a plugin brought
            // (a 2D world's file): what the level editor opens is a level.
            let mut queries = vec![AssetQuery::extension("level")];
            queries.extend(
                game::level_extensions()
                    .into_iter()
                    .map(AssetQuery::extension),
            );
            (Vec::new(), queries)
        } else {
            (instance_classes, Vec::new())
        };
        let picker =
            cx.new(|cx| AssetPicker::new(selected, builtins, Some(root), queries, window, cx));
        let name = key.to_owned();
        let subscription = cx.subscribe(&picker, move |this, picker, _: &AssetPickedEvent, cx| {
            let chosen = picker.read(cx).selected_path().to_owned();
            if let Some(settings) = this.game.as_mut() {
                if name == game::STARTUP_LEVEL {
                    settings.set_level(&chosen);
                } else if name == game::LEVELS {
                    settings.add_level(&chosen);
                } else {
                    settings.set_game_instance(&chosen);
                }
                crate::handlers::mark_changed(this, false);
                cx.notify();
            }
        });
        self.game_pickers.insert(
            key.to_owned(),
            GamePicker {
                picker: picker.clone(),
                _subscription: subscription,
            },
        );
        Some(picker)
    }

    /// The Included Levels row: the default level (always shipped, not
    /// removable), each level added to the list with a remove button, and an
    /// Add Level picker.
    fn render_levels_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(picker) = self.game_picker(game::LEVELS, window, cx) else {
            return gpui::div().child(self.no_project()).into_any_element();
        };
        let Some(settings) = self.game.as_ref() else {
            return gpui::div().into_any_element();
        };
        let default = match settings.default_level(default_map().as_deref()) {
            DefaultLevel::Level(level) | DefaultLevel::Automatic(Some(level)) => Some(level),
            _ => None,
        };
        let listed = settings.levels();
        let mut column = v_flex().gap_1().items_end();
        if let Some(default) = default {
            column = column.child(gpui::div().text_sm().child(SharedString::from(format!(
                "{} (default level)",
                file_name(&default)
            ))));
        }
        for (index, level) in listed.into_iter().enumerate() {
            let removed = level.clone();
            column = column.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        gpui::div()
                            .text_sm()
                            .child(SharedString::from(file_name(&level))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("game-level-remove-{index}")))
                            .label("Remove")
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(settings) = this.game.as_mut() {
                                    settings.remove_level(&removed);
                                    crate::handlers::mark_changed(this, false);
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        column
            .child(
                Popover::<AssetPicker>::new(SharedString::from("game-levels-picker"))
                    .anchor(Corner::TopRight)
                    .trigger(
                        Button::new(SharedString::from("game-levels-add"))
                            .label("Add Level")
                            .dropdown_caret(true)
                            .outline()
                            .small()
                            .min_w(px(200.0)),
                    )
                    .content(move |_, _| picker.clone()),
            )
            .into_any_element()
    }

    /// A switch over one of the page's keys.
    fn render_switch_field(
        &mut self,
        id: &'static str,
        read: fn(&GameSettings) -> bool,
        write: fn(&mut GameSettings, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(settings) = self.game.as_ref() else {
            return gpui::div().child(self.no_project()).into_any_element();
        };
        Switch::new(id)
            .checked(read(settings))
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                if let Some(settings) = this.game.as_mut() {
                    write(settings, *checked);
                    crate::handlers::mark_changed(this, false);
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// The control of a Game page row.
    pub(crate) fn render_game_field(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if key == game::LEVELS {
            return self.render_levels_field(window, cx);
        }
        if key == game::ONLY_USED_PACKAGE_FILES {
            return self.render_switch_field(
                "game-only-used-package-files",
                GameSettings::only_used_package_files,
                GameSettings::set_only_used_package_files,
                cx,
            );
        }
        if key == game::LOADING_SCREEN {
            return self.render_switch_field(
                "game-loading-screen",
                GameSettings::loading_screen,
                GameSettings::set_loading_screen,
                cx,
            );
        }
        let Some(picker) = self.game_picker(key, window, cx) else {
            return gpui::div().child(self.no_project()).into_any_element();
        };
        let Some(settings) = self.game.as_ref() else {
            return gpui::div().into_any_element();
        };
        let label: SharedString = label_of(settings, key).into();
        let none_disabled = if key == game::GAME_INSTANCE {
            settings.game_instance().is_none()
        } else {
            settings.default_level(default_map().as_deref()) == DefaultLevel::None
        };
        let key = key.to_owned();
        let cleared = key.clone();
        h_flex()
            .gap_1()
            .items_center()
            .child(AssetPicker::control(
                picker.clone(),
                SharedString::from(format!("game-{key}-picker")),
                Corner::TopRight,
                Button::new(SharedString::from(format!("game-{key}")))
                    .outline()
                    .small()
                    .min_w(px(200.0)),
                label,
            ))
            .child(
                Button::new(SharedString::from(format!("game-{key}-none")))
                    .label("None")
                    .ghost()
                    .small()
                    .disabled(none_disabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(settings) = this.game.as_mut() else {
                            return;
                        };
                        if cleared == game::STARTUP_LEVEL {
                            // Explicitly none: no fallback.
                            settings.set_no_level();
                        } else {
                            settings.reset(game::GAME_INSTANCE);
                        }
                        // The picker's highlight starts over.
                        this.game_pickers.remove(&cleared);
                        crate::handlers::mark_changed(this, false);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}
