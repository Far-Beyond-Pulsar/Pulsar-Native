//! Object Header Section - Name, visibility, and lock status
//!
//! This component provides editable fields for basic object properties that appear
//! at the top of the properties panel.

use engine_backend::scene::level_streaming::layers::LAYER_PROP;
use engine_backend::scene::level_streaming::ALWAYS_LOADED_PROP;
use engine_backend::scene::lock::SceneLockExt as _;
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::sync::Arc;
use ui::{h_flex, v_flex, ActiveTheme};

use super::bindings::bound_field::{BoolBoundField, StringBoundField};
use crate::core::commands::{execute_command, SceneCommand};
use crate::scene_edit::split_files::layers_of;
use crate::state::LevelEditorState;
use crate::ui::names_menu::{listed, names_button};
use engine_backend::scene::{SceneWorldExt, SharedScene};

/// The layer that `text` puts an object in, empty for none. `None` when the
/// object, in the layer `now`, is in that already.
fn layer_from(text: &str, now: &str) -> Option<String> {
    if text == now {
        // Also one with a comma, which a level may have.
        return None;
    }
    // Lists of layers have commas between them.
    let layer = text.replace(',', " ").trim().to_owned();
    // Showing the layer in its field is a change to that too.
    (now.trim() != layer).then_some(layer)
}

/// Put the object `id` in `layer`, or in none when that is empty. Whether
/// anything changed.
fn set_layer(state: &mut LevelEditorState, id: &str, layer: &str) -> bool {
    let found = {
        let world = state.scene.world();
        crate::scene_edit::objects::get_object(&world, id)
    };
    let Some(mut data) = found else {
        return false;
    };
    let now = data.props.get(LAYER_PROP).and_then(|now| now.as_str());
    let Some(layer) = layer_from(layer, now.unwrap_or_default()) else {
        return false;
    };
    if layer.is_empty() {
        data.props.remove(LAYER_PROP);
    } else {
        let layer = serde_json::Value::String(layer);
        data.props.insert(LAYER_PROP.to_owned(), layer);
    }
    execute_command(state, SceneCommand::UpdateObject { data }).changed
}

/// Object header section showing name, visibility, and locked status
pub struct ObjectHeaderSection {
    name_field: Entity<StringBoundField>,
    layer_field: Entity<StringBoundField>,
    always_field: Entity<BoolBoundField>,
    range_field: Entity<StringBoundField>,
    visible_field: Entity<BoolBoundField>,
    locked_field: Entity<BoolBoundField>,
    /// What the sub-object count row reads: the object and its scene.
    object_id: String,
    scene_db: SharedScene,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
}

impl ObjectHeaderSection {
    pub fn new(
        object_id: String,
        scene_db: SharedScene,
        state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        use super::bindings::field_bindings::{BoolFieldBinding, StringFieldBinding};

        // Name/visible/locked all go through `SceneCommand`/`execute_command`
        // now, not `scene_edit::objects::update_object`
        // (whole-object overwrite, and -- despite a since-removed comment
        // claiming otherwise -- never actually undo-tracked).

        // Name field. Getters use the targeted component reads (see
        // `scene_edit::objects::get_object_name`'s doc) — these run on every scene
        // revision bump while this object is selected, and a whole-object
        // read per bump scaled the panel's cost with component count.
        let name_field = cx.new(|cx| {
            let state_arc = state_arc.clone();
            StringBoundField::new(
                StringFieldBinding::new_with_db(
                    |id, db| {
                        let world = db.read_traced();
                        crate::scene_edit::objects::get_object_name(&world.world, id)
                    },
                    move |id, name, _db| {
                        execute_command(
                            &mut state_arc.write(),
                            SceneCommand::SetName {
                                id: id.clone(),
                                name,
                            },
                        )
                        .changed
                    },
                ),
                t!("LevelEditor.Properties.Name"),
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let layer_field = cx.new(|cx| {
            let state_arc = state_arc.clone();
            StringBoundField::new(
                StringFieldBinding::new_with_db(
                    |id, db| {
                        let world = db.read_traced();
                        crate::scene_edit::objects::get_object_layer(&world.world, id)
                    },
                    move |id, layer, _db| set_layer(&mut state_arc.write(), id, &layer),
                ),
                t!("LevelEditor.Properties.Layer"),
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let always_field = cx.new(|cx| {
            let state_arc = state_arc.clone();
            BoolBoundField::new(
                BoolFieldBinding::new_with_db(
                    |id, db| {
                        let world = db.read_traced();
                        crate::scene_edit::objects::is_always_loaded(&world.world, id)
                    },
                    move |id, always, _db| {
                        let mut state = state_arc.write();
                        let found = {
                            let world = state.scene.world();
                            crate::scene_edit::objects::get_object(&world, id)
                        };
                        let Some(mut data) = found else {
                            return false;
                        };
                        if always {
                            let always = serde_json::Value::Bool(true);
                            data.props.insert(ALWAYS_LOADED_PROP.to_owned(), always);
                        } else {
                            data.props.remove(ALWAYS_LOADED_PROP);
                        }
                        execute_command(&mut state, SceneCommand::UpdateObject { data }).changed
                    },
                ),
                t!("LevelEditor.Properties.AlwaysLoaded"),
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let range_field = cx.new(|cx| {
            let state_arc = state_arc.clone();
            StringBoundField::new(
                StringFieldBinding::new_with_db(
                    |id, db| {
                        let world = db.read_traced();
                        crate::scene_edit::objects::get_load_range(&world.world, id)
                    },
                    move |id, typed, _db| {
                        let mut state = state_arc.write();
                        let found = {
                            let world = state.scene.world();
                            crate::scene_edit::objects::get_object(&world, id)
                        };
                        let Some(mut data) = found else {
                            return false;
                        };
                        // Showing the stored range is a change too.
                        crate::scene_edit::objects::set_load_range(&mut data, &typed)
                            && execute_command(&mut state, SceneCommand::UpdateObject { data })
                                .changed
                    },
                ),
                t!("LevelEditor.Streaming.LoadRange"),
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });
        let input = range_field.read(cx).input.clone();
        input.update(cx, |input, cx| {
            let hint = t!("LevelEditor.Streaming.ObjectRangeHint").into_owned();
            input.set_placeholder(hint, window, cx);
        });

        // Visible field
        let visible_field = cx.new(|cx| {
            let state_arc = state_arc.clone();
            BoolBoundField::new(
                BoolFieldBinding::new_with_db(
                    |id, db| {
                        let world = db.read_traced();
                        crate::scene_edit::objects::get_object_visibility(&world.world, id)
                            .map(|(visible, _)| visible)
                    },
                    move |id, visible, _db| {
                        execute_command(
                            &mut state_arc.write(),
                            SceneCommand::SetVisibility {
                                id: id.clone(),
                                visible: Some(visible),
                                locked: None,
                            },
                        )
                        .changed
                    },
                ),
                t!("LevelEditor.Properties.Visible").to_string(),
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        // Locked field
        let (row_id, row_db) = (object_id.clone(), scene_db.clone());
        let row_state = state_arc.clone();
        let locked_field = cx.new(|cx| {
            BoolBoundField::new(
                BoolFieldBinding::new_with_db(
                    |id, db| {
                        let world = db.read_traced();
                        crate::scene_edit::objects::get_object_visibility(&world.world, id)
                            .map(|(_, locked)| locked)
                    },
                    move |id, locked, _db| {
                        execute_command(
                            &mut state_arc.write(),
                            SceneCommand::SetVisibility {
                                id: id.clone(),
                                visible: None,
                                locked: Some(locked),
                            },
                        )
                        .changed
                    },
                ),
                t!("LevelEditor.Properties.Locked").to_string(),
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        name_field
            .read(cx)
            .input
            .clone()
            .update(cx, |state, _| state.set_collab_field("Name"));
        Self {
            name_field,
            layer_field,
            always_field,
            range_field,
            visible_field,
            locked_field,
            object_id: row_id,
            scene_db: row_db,
            state_arc: row_state,
        }
    }

    /// Refresh all fields when scene data changes externally
    pub fn refresh(&self, window: &mut Window, cx: &mut App) {
        self.name_field
            .update(cx, |field, cx| field.refresh(window, cx));
        self.layer_field
            .update(cx, |field, cx| field.refresh(window, cx));
        self.always_field
            .update(cx, |field, cx| field.refresh(window, cx));
        self.range_field
            .update(cx, |field, cx| field.refresh(window, cx));
        self.visible_field
            .update(cx, |field, cx| field.refresh(window, cx));
        self.locked_field
            .update(cx, |field, cx| field.refresh(window, cx));
    }
}

impl ObjectHeaderSection {
    /// The layer's field, with a menu of the layers there are. A click on the
    /// one the object is in takes it out.
    fn layer_row(&self) -> impl IntoElement {
        let names = {
            let (id, scene) = (self.object_id.clone(), self.scene_db.clone());
            move || {
                let scene = scene.read_traced();
                let own = crate::scene_edit::objects::get_object_layer(&scene.world, &id);
                listed(&layers_of(&scene.world), own.as_deref())
            }
        };
        let (id, state) = (self.object_id.clone(), self.state_arc.clone());
        let field = self.layer_field.downgrade();
        let choose = move |name: &str, window: &mut Window, cx: &mut App| {
            let mut state = state.write();
            let own = crate::scene_edit::objects::get_object_layer(&state.scene.world(), &id);
            let name = if own.as_deref().map(str::trim) == Some(name) {
                ""
            } else {
                name
            };
            set_layer(&mut state, &id, name);
            drop(state);
            let _ = field.update(cx, |field, cx| field.show(window, cx));
        };
        h_flex()
            .w_full()
            .items_center()
            .child(div().flex_1().child(self.layer_field.clone()))
            .child(names_button("object-layers", names, choose))
    }

    /// "3 of 4,007,012 plants selected" when the object holds selected sub-objects (a layer's plants).
    fn sub_object_row(&self) -> Option<String> {
        let scene = self.scene_db.read_traced();
        let world = &scene.world;
        let entity = world.entity_for(&self.object_id)?;
        engine_backend::scene::pick::sub_object_line(world, entity)
    }

    /// "Loads from 1024 m" for an object with a load range of its own: the grid
    /// rounds what was typed.
    fn range_row(&self) -> Option<String> {
        let own = {
            let scene = self.scene_db.read_traced();
            crate::scene_edit::objects::get_load_range(&scene.world, &self.object_id)?
        };
        let metres = own.parse().ok()?;
        let given = self
            .state_arc
            .read()
            .scene
            .world_settings
            .range_for(metres)?;
        Some(t!("LevelEditor.Streaming.ObjectRangeGiven", metres = given).into_owned())
    }
}

impl Render for ObjectHeaderSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sub_objects = self.sub_object_row();
        let range = self.range_row();
        v_flex()
            .w_full()
            .gap_0p5()
            .px_2()
            .py_1()
            .bg(cx.theme().background)
            .rounded(px(4.0))
            .border_1()
            .border_color(cx.theme().border)
            // Name field
            .child(self.name_field.clone())
            .child(self.layer_row())
            .child(self.always_field.clone())
            .child(
                div()
                    .id("load-range")
                    .w_full()
                    .tooltip(|window, cx| {
                        let help = t!("LevelEditor.Streaming.ObjectRangeHelp").into_owned();
                        let help = move |_: &mut Window, _: &mut App| {
                            div().max_w(px(320.0)).child(help.clone())
                        };
                        ui::tooltip::Tooltip::element(help).build(window, cx)
                    })
                    .child(self.range_field.clone())
                    .when_some(range, |this, row| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(row),
                        )
                    }),
            )
            // Visibility and Locked toggles in a row
            .child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .child(div().flex_1().child(self.visible_field.clone()))
                    .child(div().flex_1().child(self.locked_field.clone())),
            )
            // How many of the object's sub-objects (a layer's plants) are selected
            .when_some(sub_objects, |this, row| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(row),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::layer_from;

    #[test]
    fn a_layer_changes_only_when_another_one_is_typed() {
        let layer = |text, now| layer_from(text, now);
        assert_eq!(layer("Night", ""), Some("Night".to_owned()));
        assert_eq!(layer("Night ", "Night"), None);
        assert_eq!(layer("", "Night"), Some(String::new()));
        assert_eq!(layer("A,B", "A"), Some("A B".to_owned()));
        assert_eq!(layer("A,B", "A B"), None);
        assert_eq!(layer("A,B", "A,B"), None, "nobody typed anything");
    }
}
