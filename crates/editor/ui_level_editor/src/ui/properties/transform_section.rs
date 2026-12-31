//! Transform Section - Property panel section for editing object transforms
//!
//! This component provides a clean UI for editing position, rotation, and scale
//! of scene objects using the field binding system for automatic sync and undo/redo.

use engine_backend::scene::lock::SceneLockExt as _;
use gpui::{prelude::*, *};
use pulsar_reflection::prims::style;
use std::sync::Arc;
use ui::{h_flex, v_flex, ActiveTheme, IconName, Sizable};
use ui_common::tokens;

use super::bindings::bound_field::NumberBoundField;
use crate::core::commands::{execute_command, SceneCommand};
use crate::state::LevelEditorState;
use engine_backend::scene::SharedScene;

#[derive(Clone, Copy)]
enum Axis {
    Position,
    Rotation,
    Scale,
}

/// Builds an `NumberFieldBinding` for one axis (x/y/z) of one transform
/// component (position/rotation/scale), routed through `SceneCommand::
/// SetTransform`/`execute_command`, not
/// `scene_edit::objects::update_object`.
///
/// Previously every one of these 9 fields used `NumberFieldBinding::new`
/// (whole-`SceneObjectData` getter/setter) whose `set()` called
/// `db.update_object(obj)` -- a full read-modify-write of the ENTIRE object,
/// which (via `sync_registered_component_props_to_scene_db`) re-serialized
/// and re-hydrated every `World`-registered component on the object on
/// *every keystroke*, and never touched the undo stack despite this
/// module's own now-removed doc claiming it did. `new_with_db`'s setter
/// closure below builds the single, minimal `SceneCommand::SetTransform`
/// for just the axis that changed and runs it through `execute_command`,
/// which is both cheaper (`scene_edit::objects::set_transform` touches only the
/// transform, not any component) and correctly undo-tracked.
fn axis_binding(
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    axis: Axis,
    index: usize,
) -> super::bindings::field_bindings::NumberFieldBinding {
    use super::bindings::field_bindings::NumberFieldBinding;

    let snap_state = state_arc.clone();
    let binding = NumberFieldBinding::new_with_db(
        move |id, db| {
            // Targeted component read, not `get_object`: this getter runs on
            // every scene revision bump under the current selection (gizmo
            // drags, AI edits, typing) for each of the 9 fields. The old
            // whole-object read cloned the props map and merged every
            // component's JSON per field per bump — cost that scaled with
            // how complex the inspected object was.
            let world = db.read_traced();
            let transform = crate::scene_edit::objects::get_object_transform(&world.world, id);
            transform.map(|t| match axis {
                Axis::Position => t.position[index],
                Axis::Rotation => f64::from(t.rotation[index]),
                Axis::Scale => f64::from(t.scale[index]),
            })
        },
        move |id, val, db| {
            let Some(t) = ({
                let world = db.read_traced();
                crate::scene_edit::objects::get_object_transform(&world.world, id)
            }) else {
                return false;
            };
            let mut position = None;
            let mut rotation = None;
            let mut scale = None;
            match axis {
                Axis::Position => {
                    let mut v = t.position;
                    v[index] = val;
                    position = Some(v);
                }
                Axis::Rotation => {
                    let mut v = t.rotation;
                    v[index] = val as f32;
                    rotation = Some(v);
                }
                Axis::Scale => {
                    let mut v = t.scale;
                    v[index] = val as f32;
                    scale = Some(v);
                }
            }
            execute_command(
                &mut state_arc.write(),
                SceneCommand::SetTransform {
                    id: id.clone(),
                    position,
                    rotation,
                    scale,
                },
            )
            .changed
        },
    );
    if !matches!(axis, Axis::Position) {
        return binding;
    }
    binding.snapped_to(move || {
        let state = snap_state.try_read()?;
        (state.editor.snap_typed_values && state.editor.location_snap > 0.0)
            // The step as typed (0.1, not 0.1f32's digits).
            .then(|| (f64::from(state.editor.location_snap) * 1e6).round() / 1e6)
    })
}

/// Transform section component for the properties panel
///
/// Displays and allows editing of:
/// - Position (X, Y, Z) with red, yellow, blue color indicators
/// - Rotation (X, Y, Z in degrees)
/// - Scale (X, Y, Z)
pub struct TransformSection {
    // Position fields
    position_x: Entity<NumberBoundField>,
    position_y: Entity<NumberBoundField>,
    position_z: Entity<NumberBoundField>,

    // Rotation fields
    rotation_x: Entity<NumberBoundField>,
    rotation_y: Entity<NumberBoundField>,
    rotation_z: Entity<NumberBoundField>,

    // Scale fields
    scale_x: Entity<NumberBoundField>,
    scale_y: Entity<NumberBoundField>,
    scale_z: Entity<NumberBoundField>,

    collapsed: bool,
}

impl TransformSection {
    pub fn new(
        object_id: String,
        scene_db: SharedScene,
        state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Position fields
        let position_x = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Position, 0),
                "X",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let position_y = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Position, 1),
                "Y",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let position_z = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Position, 2),
                "Z",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        // Rotation fields
        let rotation_x = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Rotation, 0),
                "X",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let rotation_y = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Rotation, 1),
                "Y",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let rotation_z = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Rotation, 2),
                "Z",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        // Scale fields
        let scale_x = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Scale, 0),
                "X",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let scale_y = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Scale, 1),
                "Y",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let scale_z = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), Axis::Scale, 2),
                "Z",
                object_id.clone(),
                scene_db,
                window,
                cx,
            )
        });

        // In a shared session each field has a name the others know it by.
        for (field, name) in [
            (&position_x, "Position X"),
            (&position_y, "Position Y"),
            (&position_z, "Position Z"),
            (&rotation_x, "Rotation X"),
            (&rotation_y, "Rotation Y"),
            (&rotation_z, "Rotation Z"),
            (&scale_x, "Scale X"),
            (&scale_y, "Scale Y"),
            (&scale_z, "Scale Z"),
        ] {
            field
                .read(cx)
                .input
                .clone()
                .update(cx, |state, _| state.set_collab_field(name));
        }
        Self {
            position_x,
            position_y,
            position_z,
            rotation_x,
            rotation_y,
            rotation_z,
            scale_x,
            scale_y,
            scale_z,
            collapsed: false,
        }
    }

    /// The text inputs of the position's three fields.
    #[cfg(test)]
    pub(crate) fn position_inputs(&self, cx: &App) -> [Entity<ui::input::InputState>; 3] {
        [&self.position_x, &self.position_y, &self.position_z]
            .map(|field| field.read(cx).input.clone())
    }

    /// Show a transform delivered by the object's subscription (a gizmo
    /// drag, a script, an undo), without reading the scene.
    pub fn show_transform(
        &self,
        transform: &engine_backend::scene::Transform,
        window: &mut Window,
        cx: &mut App,
    ) {
        let transform = transform.load();
        let fields = [
            (&self.position_x, transform.position[0]),
            (&self.position_y, transform.position[1]),
            (&self.position_z, transform.position[2]),
            (&self.rotation_x, f64::from(transform.rotation[0])),
            (&self.rotation_y, f64::from(transform.rotation[1])),
            (&self.rotation_z, f64::from(transform.rotation[2])),
            (&self.scale_x, f64::from(transform.scale[0])),
            (&self.scale_y, f64::from(transform.scale[1])),
            (&self.scale_z, f64::from(transform.scale[2])),
        ];
        for (field, value) in fields {
            field.update(cx, |field, cx| field.show(value, window, cx));
        }
    }

    fn toggle_collapsed(&mut self, cx: &mut Context<Self>) {
        self.collapsed = !self.collapsed;
        cx.notify();
    }

    /// Render a vector3 field (Position, Rotation, or Scale) with color-coded axes
    fn render_vector3_field(
        &self,
        label: &str,
        x_field: &Entity<NumberBoundField>,
        y_field: &Entity<NumberBoundField>,
        z_field: &Entity<NumberBoundField>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // The name sits above: three inputs need the panel's whole width.
        let theme = cx.theme();
        let (east, up, north) = (theme.red, theme.yellow, theme.blue);
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label.to_string()),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .child(self.render_axis_field(x_field, east, cx))
                    .child(self.render_axis_field(y_field, up, cx))
                    .child(self.render_axis_field(z_field, north, cx)),
            )
    }

    /// Render a single axis input with colored indicator
    fn render_axis_field(
        &self,
        field: &Entity<NumberBoundField>,
        axis_color: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // We need to override the default NumberBoundField rendering to add the colored axis indicator
        // Get the label from the field
        let label = field.read(cx).label.clone();
        let input = field.read(cx).input.clone();

        // A vector's tinted box (`style::vector_value`) holding an input.
        h_flex()
            .flex_1()
            .min_w_0()
            .h(px(style::ROW_HEIGHT))
            .items_center()
            .pl_1p5()
            .rounded(px(3.0))
            .bg(cx.theme().muted.opacity(0.3))
            .overflow_hidden()
            .font_family(tokens::MONO)
            .child(div().text_xs().text_color(axis_color).child(label))
            .child(
                div().flex_1().min_w_0().h_full().child(
                    ui::input::NumberInput::new(&input)
                        .appearance(false) // No border/background from NumberInput
                        .xsmall(),
                ),
            )
    }
}

impl Render for TransformSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .rounded(px(4.0))
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .child(
                // Section header - clickable to toggle
                h_flex()
                    .id("transform-section-header")
                    .w_full()
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .bg(cx.theme().sidebar)
                    .when(!self.collapsed, |this| {
                        this.border_b_1().border_color(cx.theme().border)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().sidebar.opacity(0.8)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _event, _window, cx| {
                            this.toggle_collapsed(cx);
                        }),
                    )
                    .child(style::chevron(!self.collapsed, cx))
                    .child(
                        ui::Icon::new(IconName::Axes)
                            .size(tokens::ICON_BUTTON)
                            .text_color(cx.theme().info),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().foreground)
                            .child("Transform"),
                    ),
            )
            .when(!self.collapsed, |this| {
                this.child(
                    // Section content - only shown when not collapsed
                    div().w_full().p_2().bg(cx.theme().background).child(
                        v_flex()
                            .gap_1p5()
                            .child(self.render_vector3_field(
                                "Position",
                                &self.position_x,
                                &self.position_y,
                                &self.position_z,
                                cx,
                            ))
                            .child(self.render_vector3_field(
                                "Rotation",
                                &self.rotation_x,
                                &self.rotation_y,
                                &self.rotation_z,
                                cx,
                            ))
                            .child(self.render_vector3_field(
                                "Scale",
                                &self.scale_x,
                                &self.scale_y,
                                &self.scale_z,
                                cx,
                            )),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{axis_binding, execute_command, Arc, Axis, LevelEditorState, SceneCommand};
    use crate::scene_edit::{ObjectType, SceneObjectData};

    /// What the field does with typed text: parse, write, read, show.
    #[test]
    fn a_position_typed_at_planetary_distance_is_read_back_exactly() {
        use super::super::bindings::field_bindings::FieldBinding as _;

        let mut state = LevelEditorState::new();
        let data = SceneObjectData {
            id: String::new(),
            name: "Far".into(),
            object_type: ObjectType::Empty,
            transform: crate::scene_edit::Transform::default(),
            visible: true,
            locked: false,
            parent: None,
            children: vec![],
            scene_path: String::new(),
            props: Default::default(),
            component_instances: None,
        };
        let command = SceneCommand::AddObject {
            data,
            parent_id: None,
        };
        let id = execute_command(&mut state, command).affected_ids[0].clone();
        let scene = state.scene.shared_scene();
        let state = Arc::new(parking_lot::RwLock::new(state));

        let typed = ["6400000.125", "-6399999.875", "12000000.001"];
        for (axis, text) in typed.iter().enumerate() {
            let binding = axis_binding(state.clone(), Axis::Position, axis);
            let value = binding.from_string(text).expect("a number");
            assert!(binding.set(&id, value, &scene));
            let read = binding.get(&id, &scene).expect("a position");
            assert_eq!(binding.to_string(&read), *text);
        }
        let position =
            crate::scene_edit::objects::get_object_transform(&state.read().scene.world(), &id)
                .expect("a transform")
                .position;
        assert_eq!(position, [6400000.125, -6399999.875, 12000000.001]);
    }
}
