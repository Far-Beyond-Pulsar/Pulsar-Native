//! "Apply to class" on the class card: asks, saying what else changes, then
//! makes the instance's overrides the class's defaults
//! ([`crate::scene_edit::apply_class`]).

use std::path::PathBuf;
use std::sync::Arc;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{prelude::*, *};
use parking_lot::RwLock;
use pulsar_class::{ApplySelection, VariableKind};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::Confirmation;
use ui::{h_flex, IconName, Sizable as _};
use ui_common::in_task::InTask as _;

use super::ObjectTypeFieldsSection;
use crate::scene_edit::apply_class;
use crate::state::LevelEditorState;

/// The room a row keeps for its apply button.
const APPLY_WIDTH: f32 = 20.0;
/// How many level names the question lists.
const LISTED_LEVELS: usize = 5;

/// A question that waits for a window to be asked in.
pub(crate) struct PendingApply {
    object_id: String,
    selection: ApplySelection,
    /// Other levels of the project that place the class.
    other_levels: Vec<String>,
}

impl ObjectTypeFieldsSection {
    /// `row` with a button that applies `selection` to the class, or the room
    /// for one when there is nothing to apply.
    pub(super) fn with_apply(
        &self,
        row: AnyElement,
        id: impl Into<SharedString>,
        selection: Option<ApplySelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = selection.map(|selection| {
            Button::new(ElementId::Name(id.into()))
                .icon(IconName::ArrowUp)
                .xsmall()
                .ghost()
                .tooltip(t!("LevelEditor.ApplyToClass.Tooltip").to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ask_apply_to_class(selection.clone(), cx);
                }))
        });
        h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().child(row))
            .child(div().w(px(APPLY_WIDTH)).flex_shrink_0().children(button))
            .into_any_element()
    }

    /// The script variables the object's class has.
    fn class_variable_names(&self) -> Vec<String> {
        let Some(view) = &self.class_view else {
            return Vec::new();
        };
        view.variables
            .iter()
            .filter(|variable| {
                !matches!(&variable.kind, VariableKind::Other(kind) if kind == "removed" || kind == "unresolved")
            })
            .map(|variable| variable.name.clone())
            // A value its variable does not take is not the class's to have.
            .filter(|name| {
                let place = pulsar_class::OverridePlace::Variable(name.clone());
                !view.conflicts.iter().any(|it| it.place == place)
            })
            .collect()
    }

    /// Why nothing can be applied right now.
    fn apply_refusal(state: &mut LevelEditorState) -> Option<String> {
        if state.scene.collab.is_some() {
            return Some(t!("LevelEditor.ApplyToClass.Shared").to_string());
        }
        state
            .scene
            .refuses_edits()
            .then(|| t!("LevelEditor.ApplyToClass.Busy").to_string())
    }

    /// Read what the question has to say, then ask it.
    pub(crate) fn ask_apply_to_class(&mut self, selection: ApplySelection, cx: &mut Context<Self>) {
        let object_id = self.object_id.clone();
        let variables = self.class_variable_names();
        let project = engine_state::get_project_path().map(PathBuf::from);
        let found = {
            let mut state = self.state_arc.write();
            let refusal = Self::apply_refusal(&mut state);
            let world = state.scene.world();
            let checked = match refusal {
                Some(reason) => Err(reason),
                None => apply_class::plan(&world, &object_id, &selection, &variables).map(drop),
            };
            let class = crate::scene_edit::classes::class_instance(&world, &object_id)
                .map(|instance| instance.class);
            let open = state.scene.current_scene.clone();
            checked.map(|()| (class, open))
        };
        let (class, open) = match found {
            Ok(found) => found,
            Err(reason) => {
                self.state_arc.write().scene.pending_notice = Some(reason);
                return;
            }
        };
        let read = cx.in_task(
            TaskDescription::new("Find levels using a class", "levels", TaskDuration::Short),
            move |_| match (project, class) {
                (Some(project), Some(class)) => {
                    apply_class::other_levels(&project, class.as_str(), open.as_deref())
                }
                _ => Vec::new(),
            },
            move |this, other_levels, cx| {
                this.pending_apply = Some(PendingApply {
                    object_id,
                    selection,
                    other_levels,
                });
                cx.notify();
            },
        );
        read.detach();
    }

    /// Ask the pending question, if there is one, once the frame is drawn.
    pub(super) fn show_pending_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_apply.is_some() {
            cx.defer_in(window, Self::ask_pending_apply);
        }
    }

    fn ask_pending_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_apply.take() else {
            return;
        };
        if pending.object_id != self.object_id {
            return;
        }
        let variables = self.class_variable_names();
        let planned = {
            let state = self.state_arc.read();
            let world = state.scene.world();
            apply_class::plan(&world, &pending.object_id, &pending.selection, &variables)
        };
        let Ok(planned) = planned else {
            return;
        };

        let class = planned.class_name.clone();
        let mut message = t!("LevelEditor.ApplyToClass.Message", class = class).to_string();
        if planned.others > 0 {
            let follow = planned.others - planned.keep_their_own;
            message.push(' ');
            message.push_str(&t!(
                "LevelEditor.ApplyToClass.Others",
                count = planned.others,
                follow = follow
            ));
        }
        if !pending.other_levels.is_empty() {
            let mut names = pending
                .other_levels
                .iter()
                .take(LISTED_LEVELS)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if pending.other_levels.len() > LISTED_LEVELS {
                names.push_str(", …");
            }
            message.push(' ');
            message.push_str(&t!("LevelEditor.ApplyToClass.OtherLevels", levels = names));
        }
        if planned.removes_components() {
            message.push(' ');
            message.push_str(&t!("LevelEditor.ApplyToClass.Removes"));
        }

        let what = Confirmation::new(t!("LevelEditor.ApplyToClass.Title").to_string())
            .message(message)
            .ok_text(t!("LevelEditor.ApplyToClass.Apply").to_string());
        let confirm = self.confirm.clone();
        confirm.ask(what, window, cx, move |this, _, cx| {
            apply_to_class(
                Arc::clone(&this.state_arc),
                pending.object_id,
                pending.selection,
                variables,
                cx,
            );
        });
        cx.notify();
    }
}

/// Write the class, then bring the level up to date.
fn apply_to_class(
    state_arc: Arc<RwLock<LevelEditorState>>,
    object_id: String,
    selection: ApplySelection,
    variables: Vec<String>,
    cx: &mut App,
) {
    // Read again: the level may have changed while the question was open.
    let planned = {
        let mut state = state_arc.write();
        if let Some(reason) = ObjectTypeFieldsSection::apply_refusal(&mut state) {
            state.scene.pending_notice = Some(reason);
            return;
        }
        let origin = state.scene.clipboard_origin();
        let world = state.scene.world();
        apply_class::plan(&world, &object_id, &selection, &variables)
            .map(|planned| (planned, origin))
    };
    let (planned, origin) = match planned {
        Ok(planned) => planned,
        Err(reason) => {
            state_arc.write().scene.pending_notice = Some(reason);
            return;
        }
    };
    let class_dir = planned.class_dir.clone();
    let change = planned.plan.change.clone();
    let written =
        editor_task_queue::writes::write_to(vec![class_dir.clone()], "Apply to class", move || {
            apply_class::write(&class_dir, &change)
        });
    cx.spawn(async move |_| {
        let class = match written.await {
            Ok(Ok(class)) => class,
            Ok(Err(reason)) => {
                tracing::error!("Could not apply to the class: {reason}");
                state_arc.write().scene.pending_notice = Some(reason);
                return;
            }
            // The write panicked; its task log says why.
            Err(_) => return,
        };
        let mut state = state_arc.write();
        // Another level was opened meanwhile: the class is changed, and this
        // level holds none of it.
        if state.scene.clipboard_origin() != origin {
            return;
        }
        apply_class::finish(&mut state, planned, Arc::clone(class.template()));
    })
    .detach();
}
