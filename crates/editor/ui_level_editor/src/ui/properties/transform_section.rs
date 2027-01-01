//! Transform Section - Property panel section for editing object transforms
//!
//! This component provides a clean UI for editing position, rotation, and scale
//! of scene objects using the field binding system for automatic sync and undo/redo.

use engine_backend::scene::lock::SceneLockExt as _;
use gpui::{prelude::*, *};
use pulsar_reflection::prims::style;
use rust_i18n::t;
use std::sync::Arc;
use ui::{h_flex, v_flex, ActiveTheme, IconName, Sizable};
use ui_common::tokens;

use super::bindings::bound_field::NumberBoundField;
use crate::core::commands::{
    execute_command_in_run, SceneCommand, TransformField, TransformOnMany,
};
use crate::state::LevelEditorState;
use crate::ui::selection::{mass_edit, MassEdit};
use engine_backend::scene::SharedScene;

type SharedState = Arc<parking_lot::RwLock<LevelEditorState>>;

/// The value held for one number of the transform of `id`, when a batch
/// preview holds one. `None` inside `None` is "nothing is held"; the outer
/// `None` means the state is busy.
fn held_value(
    state: &SharedState,
    id: &str,
    field: TransformField,
    axis: usize,
) -> Option<Option<f64>> {
    let state = state.try_read()?;
    let selection = state.scene.selected_objects();
    Some(
        state
            .batch_preview
            .held_moves(&selection)
            .iter()
            .find(|held| {
                held.field == field && held.axis == axis && held.ids.iter().any(|held| held == id)
            })
            .map(|held| held.value),
    )
}

/// Write a typed or stepped number: on every selected object when they share
/// one archetype (held while a batch preview is on), else on `id` alone.
fn write_axis(
    state: &mut LevelEditorState,
    id: &str,
    field: TransformField,
    axis: usize,
    value: f64,
    run: Option<u64>,
) -> bool {
    let MassEdit::All(peers) = mass_edit(state, id) else {
        let found = {
            let world = state.scene.world();
            crate::scene_edit::objects::get_object_transform(&world, id)
        };
        let Some(t) = found else {
            return false;
        };
        let (mut position, mut rotation, mut scale) = (None, None, None);
        match field {
            TransformField::Position => {
                let mut v = t.position;
                v[axis] = value;
                position = Some(v);
            }
            TransformField::Rotation => {
                let mut v = t.rotation;
                v[axis] = value as f32;
                rotation = Some(v);
            }
            TransformField::Scale => {
                let mut v = t.scale;
                v[axis] = value as f32;
                scale = Some(v);
            }
        }
        let command = SceneCommand::SetTransform {
            id: id.to_string(),
            position,
            rotation,
            scale,
        };
        return execute_command_in_run(state, command, run).changed;
    };
    let edit = TransformOnMany {
        ids: std::iter::once(id.to_string()).chain(peers).collect(),
        field,
        axis,
        value,
    };
    if !state.batch_preview.on {
        let command = SceneCommand::ApplyToMany {
            transforms: vec![edit],
            properties: Vec::new(),
        };
        return execute_command_in_run(state, command, run).changed;
    }
    // A value every object already has is nothing to hold.
    let unchanged = {
        let world = state.scene.world();
        edit.ids.iter().all(|id| {
            crate::scene_edit::objects::get_object_transform(&world, id).is_some_and(|now| {
                let now = super::batch_preview::number(&now, &edit);
                match field {
                    TransformField::Position => now == value,
                    _ => now as f32 == value as f32,
                }
            })
        })
    };
    if unchanged {
        state.batch_preview.forget_move(field, axis);
    } else {
        let selection = state.scene.selected_objects();
        state.batch_preview.hold_move(selection, edit);
    }
    // What is held changed, or may have.
    true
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
    state_arc: SharedState,
    field: TransformField,
    index: usize,
) -> super::bindings::field_bindings::NumberFieldBinding {
    use super::bindings::field_bindings::NumberFieldBinding;

    let snap_state = state_arc.clone();
    let read_state = state_arc.clone();
    let binding = NumberFieldBinding::new_with_db(
        move |id, db| {
            if let Some(Some(held)) = held_value(&read_state, id, field, index) {
                return Some(held);
            }
            // Targeted component read, not `get_object`: this getter runs on
            // every scene revision bump under the current selection (gizmo
            // drags, AI edits, typing) for each of the 9 fields. The old
            // whole-object read cloned the props map and merged every
            // component's JSON per field per bump — cost that scaled with
            // how complex the inspected object was.
            let world = db.read_traced();
            let transform = crate::scene_edit::objects::get_object_transform(&world.world, id);
            transform.map(|t| match field {
                TransformField::Position => t.position[index],
                TransformField::Rotation => f64::from(t.rotation[index]),
                TransformField::Scale => f64::from(t.scale[index]),
            })
        },
        move |id, val, run, _db| write_axis(&mut state_arc.write(), id, field, index, val, run),
    );
    if field != TransformField::Position {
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

    object_id: String,
    scene_db: SharedScene,
    state_arc: SharedState,
    /// The held values the fields show, X, Y, Z of position, rotation, scale.
    shown_held: [Option<f64>; 9],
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
                axis_binding(state_arc.clone(), TransformField::Position, 0),
                "X",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let position_y = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), TransformField::Position, 1),
                "Y",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let position_z = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), TransformField::Position, 2),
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
                axis_binding(state_arc.clone(), TransformField::Rotation, 0),
                "X",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let rotation_y = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), TransformField::Rotation, 1),
                "Y",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let rotation_z = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), TransformField::Rotation, 2),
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
                axis_binding(state_arc.clone(), TransformField::Scale, 0),
                "X",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let scale_y = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), TransformField::Scale, 1),
                "Y",
                object_id.clone(),
                scene_db.clone(),
                window,
                cx,
            )
        });

        let scale_z = cx.new(|cx| {
            NumberBoundField::new(
                axis_binding(state_arc.clone(), TransformField::Scale, 2),
                "Z",
                object_id.clone(),
                scene_db.clone(),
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
            object_id,
            scene_db,
            state_arc,
            shown_held: [None; 9],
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
        let values = [
            transform.position[0],
            transform.position[1],
            transform.position[2],
            f64::from(transform.rotation[0]),
            f64::from(transform.rotation[1]),
            f64::from(transform.rotation[2]),
            f64::from(transform.scale[0]),
            f64::from(transform.scale[1]),
            f64::from(transform.scale[2]),
        ];
        for (at, (field, value)) in self.fields().into_iter().zip(values).enumerate() {
            let value = self.held(at).flatten().unwrap_or(value);
            field.update(cx, |field, cx| field.show(value, window, cx));
        }
    }

    fn fields(&self) -> [&Entity<NumberBoundField>; 9] {
        [
            &self.position_x,
            &self.position_y,
            &self.position_z,
            &self.rotation_x,
            &self.rotation_y,
            &self.rotation_z,
            &self.scale_x,
            &self.scale_y,
            &self.scale_z,
        ]
    }

    fn held(&self, at: usize) -> Option<Option<f64>> {
        const FIELDS: [TransformField; 3] = [
            TransformField::Position,
            TransformField::Rotation,
            TransformField::Scale,
        ];
        held_value(&self.state_arc, &self.object_id, FIELDS[at / 3], at % 3)
    }

    #[cfg(test)]
    pub(crate) fn shown_held(&self) -> [Option<f64>; 9] {
        self.shown_held
    }

    /// Show a value that became held, and put back the object's own where a
    /// hold ended (applied, discarded, or the preview switched off).
    fn follow_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut now = self.shown_held;
        for (at, held) in now.iter_mut().enumerate() {
            if let Some(value) = self.held(at) {
                *held = value;
            }
        }
        if now == self.shown_held {
            return;
        }
        let was = std::mem::replace(&mut self.shown_held, now);
        let transform = {
            let world = self.scene_db.read_traced();
            crate::scene_edit::objects::get_object_transform(&world.world, &self.object_id)
        };
        let Some(t) = transform else {
            return;
        };
        let own = [
            t.position[0],
            t.position[1],
            t.position[2],
            f64::from(t.rotation[0]),
            f64::from(t.rotation[1]),
            f64::from(t.rotation[2]),
            f64::from(t.scale[0]),
            f64::from(t.scale[1]),
            f64::from(t.scale[2]),
        ];
        let fields = self.fields().map(Clone::clone);
        let changes: Vec<_> = (0..9)
            .filter(|at| was[*at] != now[*at])
            .map(|at| (fields[at].clone(), now[at], own[at]))
            .collect();
        window.defer(cx, move |window, cx| {
            for (field, held, own) in changes {
                field.update(cx, |field, cx| match held {
                    Some(value) => field.show(value, window, cx),
                    None => field.reset(own, window, cx),
                });
            }
        });
    }

    fn toggle_collapsed(&mut self, cx: &mut Context<Self>) {
        self.collapsed = !self.collapsed;
        cx.notify();
    }

    /// Render a vector3 field (Position, Rotation, or Scale) with color-coded axes
    fn render_vector3_field(
        &self,
        label: &str,
        held: bool,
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
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label.to_string())
                    .when(held, |row| {
                        row.child(
                            div()
                                .text_color(theme.warning)
                                .child(t!("LevelEditor.Properties.Held").to_string()),
                        )
                    }),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_held(window, cx);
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
                            .child(t!("LevelEditor.Properties.Transform").to_string()),
                    ),
            )
            .when(!self.collapsed, |this| {
                this.child(
                    // Section content - only shown when not collapsed
                    div().w_full().p_2().bg(cx.theme().background).child(
                        v_flex()
                            .gap_1p5()
                            .child(self.render_vector3_field(
                                &t!("LevelEditor.Properties.Position"),
                                self.shown_held[0..3].iter().any(Option::is_some),
                                &self.position_x,
                                &self.position_y,
                                &self.position_z,
                                cx,
                            ))
                            .child(self.render_vector3_field(
                                &t!("LevelEditor.Properties.Rotation"),
                                self.shown_held[3..6].iter().any(Option::is_some),
                                &self.rotation_x,
                                &self.rotation_y,
                                &self.rotation_z,
                                cx,
                            ))
                            .child(self.render_vector3_field(
                                &t!("LevelEditor.Properties.Scale"),
                                self.shown_held[6..9].iter().any(Option::is_some),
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
mod play_tests {
    use super::{write_axis, TransformField};
    use crate::commands::{execute_command, SceneCommand};
    use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
    use crate::state::LevelEditorState;
    use pulsar_game::tick::TickLoop;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const INTENSITY: &str = "intensity";

    fn add_light(state: &mut LevelEditorState) -> String {
        let data = SceneObjectData {
            id: String::new(),
            name: "Lamp".to_string(),
            object_type: ObjectType::Empty,
            transform: Transform::default(),
            visible: true,
            locked: false,
            parent: None,
            children: vec![],
            scene_path: String::new(),
            props: Default::default(),
            component_instances: None,
        };
        let added = SceneCommand::AddObject {
            data,
            parent_id: None,
        };
        let id = execute_command(state, added).affected_ids.remove(0);
        let light = serde_json::to_value(
            installed_plugins::lights_plugin::lights_component::LightComponent::default(),
        )
        .unwrap();
        let mut world = state.scene.world_mut();
        crate::scene_edit::components::add_component(
            &mut world,
            &id,
            "LightComponent".to_string(),
            light,
        );
        id
    }

    fn transform(state: &LevelEditorState, id: &str) -> Transform {
        crate::scene_edit::objects::get_object_transform(&state.scene.world(), id)
            .expect("the object stays")
    }

    fn intensity(state: &LevelEditorState, id: &str) -> f32 {
        let world = state.scene.world();
        *crate::scene_edit::components::read_live_component_property(
            &world,
            id,
            "LightComponent",
            0,
            INTENSITY,
        )
        .expect("the property is readable")
        .downcast_ref::<f32>()
        .expect("intensity is a number")
    }

    /// The real tick loop, on a thread of its own and on the editor's scene
    /// as a Play shares it, writes an object while the Inspector reads it and
    /// types into it. Neither sees half of the other's write or loses it.
    #[test]
    fn the_inspector_reads_and_edits_beside_the_running_game() {
        const ROUNDS: u64 = 200;
        let mut state = LevelEditorState::new();
        let id = add_light(&mut state);
        state.scene.enter_play_mode();

        let mut game = TickLoop::with_scene_store(
            Arc::clone(&state.scene.scene),
            pulsar_game::TickMode::Fixed {
                dt: Duration::from_micros(500),
            },
            1,
        );
        let ticks = Arc::new(AtomicU64::new(0));
        // What the game last found in the numbers the Inspector types.
        let heard = Arc::new(AtomicU64::new(0));
        let (counting, hearing, object) = (ticks.clone(), heard.clone(), id.clone());
        game.schedule.add_system("turns the lamp", move |world, _| {
            let tick = counting.load(Ordering::Acquire) + 1;
            let angle = (tick % 90) as f32;
            crate::scene_edit::objects::set_transform(
                world,
                &object,
                None,
                Some([0.0, angle, angle]),
                None,
            );
            let typed = crate::scene_edit::objects::get_object_transform(world, &object)
                .map_or(0.0, |now| now.position[0]);
            hearing.store(typed as u64, Ordering::Release);
            counting.store(tick, Ordering::Release);
        });
        let running = game.running_flag.clone();
        let looping = std::thread::spawn(move || game.run_blocking());

        let patience = Instant::now() + Duration::from_secs(60);
        let wait_until = |done: &dyn Fn() -> bool| {
            while !done() {
                assert!(Instant::now() < patience, "the game stopped ticking");
                std::thread::yield_now();
            }
        };
        wait_until(&|| ticks.load(Ordering::Acquire) > 0);
        let first = ticks.load(Ordering::Acquire);

        for round in 1..=ROUNDS {
            let value = round as f64;
            write_axis(&mut state, &id, TransformField::Position, 0, value, None);
            let light = SceneCommand::SetComponentProperty {
                id: id.clone(),
                class_name: "LightComponent".to_string(),
                component_index: 0,
                prop_name: INTENSITY.to_string(),
                value: Box::new(round as f32),
            };
            assert!(execute_command(&mut state, light).changed);

            let now = transform(&state, &id);
            assert_eq!(now.position[0], value, "the game keeps what was typed");
            assert_eq!(now.rotation[1], now.rotation[2], "half a tick was read");
            assert_eq!(intensity(&state, &id), round as f32);
        }
        wait_until(&|| heard.load(Ordering::Acquire) == ROUNDS);
        assert!(ticks.load(Ordering::Acquire) > first, "the game ran on");

        running.store(false, Ordering::SeqCst);
        looping.join().expect("the loop ends");
        state.scene.exit_play_mode();
        assert_eq!(transform(&state, &id).position[0], 0.0);
        assert_eq!(transform(&state, &id).rotation, [0.0; 3]);
    }
}
