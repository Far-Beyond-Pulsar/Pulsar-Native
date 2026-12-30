use crate::scene_edit::ObjectType;
use crate::scene_edit::SceneObjectData;
use crate::state::{HierarchyDragPayload, LevelEditorState};
use engine_backend::subsystems::render::helio_renderer::HelioEditorMailbox;
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    hierarchical_tree::tree_colors,
    menu::popup_menu::PopupMenu,
    ActiveTheme, HierarchicalTreeView, HierarchyConfig, HierarchyItem, HierarchyLayout,
    HierarchyListState, IconName, Sizable,
};

/// GPUI Render impl for the hierarchy drag ghost label.
impl Render for HierarchyDragPayload {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded(px(4.0))
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().foreground)
            .child(self.object_name.clone())
    }
}

// ── Scene Object Item ─────────────────────────────────────────────────────────

/// How an object relates to a placed class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClassRole {
    None,
    /// A placed class instance: shown as one class object.
    Root,
    /// A child object the class generated (rebuilt from the class, not
    /// saved on its own): nested under its root and marked class-owned.
    Owned,
    /// Generated content of a level instance (shown by a sublevel display, or
    /// added to an in-memory instance): rebuilt from its source, never saved
    /// with this level, edited by changing the source.
    Instanced,
    /// In a region that is not open: only its file has it.
    Closed,
}

#[derive(Clone)]
struct SceneObjectItem {
    object: Rc<crate::scene_edit::objects::HierarchyObjectProjection>,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    is_selected: bool,
    is_folder: bool,
    class_role: ClassRole,
    /// The object's authored movability (from
    /// `helio_component::components::object_movability`); `None` for objects
    /// with no mesh or light.
    movability: Option<helio_component::components::ObjectMovability>,
    /// Colors of the other participants who have this object selected (a
    /// shared session).
    others: Vec<u32>,
}

/// Object ids in the order the tree shows them (expanded branches only).
fn visible_order(state: &LevelEditorState) -> Vec<String> {
    let (objects, root_ids) = {
        let world = state.scene.world();
        crate::scene_edit::objects::get_hierarchy_projection(&world)
    };
    let children: std::collections::HashMap<&str, &Vec<String>> = objects
        .iter()
        .map(|object| (object.id.as_str(), &object.children))
        .collect();
    let mut order = Vec::with_capacity(objects.len());
    let mut stack: Vec<&String> = root_ids.iter().rev().collect();
    while let Some(id) = stack.pop() {
        order.push(id.clone());
        if state.hierarchy.is_object_expanded(id) {
            if let Some(kids) = children.get(id.as_str()) {
                stack.extend(kids.iter().rev());
            }
        }
    }
    order
}

/// Row click with the held modifiers: plain selects one row, ctrl/cmd toggles
/// a row in the selection, shift selects the range from the anchor.
pub(crate) fn apply_row_selection(state: &mut LevelEditorState, id: &str, modifiers: &Modifiers) {
    // A click on a row means the object, also when it is already selected with sub-objects
    // selected inside it (a viewport click on one of them).
    engine_backend::scene::pick::clear_instance_selection(&mut state.scene.world_mut());
    let primary = state.scene.selected_object();
    if modifiers.shift {
        let order = visible_order(state);
        let anchor = state
            .hierarchy
            .selection_anchor
            .clone()
            .or_else(|| primary.clone())
            .unwrap_or_else(|| id.to_string());
        let from = order.iter().position(|row| *row == anchor);
        let to = order.iter().position(|row| row == id);
        if let (Some(from), Some(to)) = (from, to) {
            let (lo, hi) = (from.min(to), from.max(to));
            // The clicked row last: it becomes the primary.
            let mut range: Vec<String> = order[lo..=hi]
                .iter()
                .filter(|row| row.as_str() != id)
                .cloned()
                .collect();
            range.push(id.to_string());
            state.hierarchy.selection_anchor = Some(anchor);
            state.scene.select_objects(&range);
            return;
        }
    }
    if modifiers.secondary() {
        // Toggle the row; adding it makes it the primary, removing it leaves
        // the most recent of the rest as the primary.
        let mut selection = state.scene.selected_objects();
        if let Some(at) = selection.iter().position(|row| row == id) {
            selection.remove(at);
        } else {
            selection.push(id.to_string());
        }
        state.hierarchy.selection_anchor = Some(id.to_string());
        state.scene.select_objects(&selection);
        return;
    }
    state.hierarchy.selection_anchor = Some(id.to_string());
    state.scene.select_object(Some(id.to_string()));
}

/// Put each selected object's origin at its own `origin` (Set Origin, "Each
/// Object"): one undo step. Returns how many objects changed.
pub(crate) fn set_selection_origins(
    state: &mut LevelEditorState,
    origin: crate::scene_edit::origin::ObjectOrigin,
) -> usize {
    let ids = state.scene.selected_objects();
    let entries = {
        let world = state.scene.world();
        crate::scene_edit::origin::object_origins(&world, &ids, origin)
    };
    apply_origins(state, entries)
}

/// Put every selected object's origin at the one point `origin` names for the
/// group (Set Origin, "Group"): one undo step. Returns how many objects
/// changed.
pub(crate) fn set_group_origin(
    state: &mut LevelEditorState,
    origin: crate::scene_edit::origin::GroupOrigin,
) -> usize {
    let ids = state.scene.selected_objects();
    let primary = state.scene.selected_object();
    let entries = {
        let world = state.scene.world();
        crate::scene_edit::origin::group_origins(&world, &ids, primary.as_deref(), origin)
    };
    apply_origins(state, entries)
}

fn apply_origins(state: &mut LevelEditorState, entries: Vec<(String, [f32; 3])>) -> usize {
    use crate::commands::{execute_command, SceneCommand};
    if entries.is_empty() {
        return 0;
    }
    execute_command(state, SceneCommand::SetPivots { entries })
        .affected_ids
        .len()
}

/// Ancestors of an object, nearest first.
fn ancestors(state: &LevelEditorState, id: &str) -> Vec<String> {
    use engine_backend::scene::SceneWorldExt;
    let world = state.scene.world();
    let mut chain = Vec::new();
    let mut at = world.entity_for(id).and_then(|e| world.parent_of(e));
    while let Some(entity) = at {
        if let Some(stable) = world.stable_id_of(entity) {
            chain.push(stable.to_string());
        }
        at = world.parent_of(entity);
    }
    chain
}

/// The selected objects a move or group applies to, in tree order: objects
/// under another selected object travel with it, and class-generated
/// children and level-instance members (owned by something else) stay put.
pub(crate) fn selection_roots(state: &LevelEditorState) -> Vec<String> {
    let picked = state.scene.selected_objects();
    let order = visible_order(state);
    let mut roots: Vec<String> = picked
        .iter()
        .filter(|id| {
            let world = state.scene.world();
            !crate::scene_edit::classes::is_generated_child(&world, id)
                && !crate::scene_edit::objects::is_instance_member(&world, id)
                && !ancestors(state, id).iter().any(|a| picked.contains(a))
        })
        .cloned()
        .collect();
    roots.sort_by_key(|id| order.iter().position(|row| row == id).unwrap_or(usize::MAX));
    roots
}

/// Move the selected objects into `folder` (`None`: the top level), keeping
/// each one's place in the world. The folder itself, and anything it sits
/// inside, are left where they are (moving them would make a cycle).
/// Returns how many objects moved.
pub(crate) fn move_selection_to(state: &mut LevelEditorState, folder: Option<String>) -> usize {
    use crate::commands::{execute_command, SceneCommand};

    let blocked: Vec<String> = match &folder {
        Some(folder) => std::iter::once(folder.clone())
            .chain(ancestors(state, folder))
            .collect(),
        None => Vec::new(),
    };
    let mut moved = 0;
    for id in selection_roots(state) {
        if blocked.contains(&id) || ancestors(state, &id).first() == folder.as_ref() {
            continue;
        }
        let result = execute_command(
            state,
            SceneCommand::ReparentObject {
                id,
                new_parent_id: folder.clone(),
            },
        );
        if result.changed {
            moved += 1;
        }
    }
    if let Some(folder) = folder {
        state.hierarchy.expanded_objects.insert(folder);
    }
    moved
}

/// Delete every selected object (with what is inside it). Returns how many
/// were removed.
///
/// With sub-objects selected inside the selected object (a layer's plants), Delete is for them,
/// never for the object ([`crate::state::SceneDomain::delete_selected_sub_objects`]).
pub(crate) fn delete_selection(state: &mut LevelEditorState) -> usize {
    use crate::commands::{execute_command, SceneCommand};
    if let Some(deleted) = state.scene.delete_selected_sub_objects() {
        return usize::from(deleted);
    }
    let mut removed = 0;
    for id in selection_roots(state) {
        if execute_command(state, SceneCommand::RemoveObject { id }).changed {
            removed += 1;
        }
    }
    removed
}

/// Put the selected objects, with everything inside them, on the editor's
/// clipboard. Whether anything was copied; the clipboard is kept if not.
pub(crate) fn copy_selection(state: &mut LevelEditorState) -> bool {
    use crate::scene_edit::clipboard;

    if state.scene.refuse_copy_of_sub_objects() {
        return false;
    }
    let roots = selection_roots(state);
    let origin = state.scene.clipboard_origin();
    let Some(copied) = clipboard::Clipboard::copy(&state.scene.world(), &roots, origin) else {
        return false;
    };
    clipboard::set(copied);
    true
}

/// [`copy_selection`], then delete what was copied. Returns how many objects
/// were removed.
pub(crate) fn cut_selection(state: &mut LevelEditorState) -> usize {
    if state.scene.refuses_edits() || !copy_selection(state) {
        return 0;
    }
    delete_selection(state)
}

/// Paste the clipboard into the open level and select the copies. Returns the
/// copies.
pub(crate) fn paste_clipboard(state: &mut LevelEditorState) -> Vec<String> {
    use crate::commands::{execute_command, SceneCommand};

    let Some(clipboard) = crate::scene_edit::clipboard::get() else {
        return Vec::new();
    };
    let result = execute_command(state, SceneCommand::PasteObjects { clipboard });
    if !result.changed {
        return Vec::new();
    }
    // What the paste put inside another copy is selected with it already.
    let copies: Vec<String> = {
        let world = state.scene.world();
        use engine_backend::scene::SceneWorldExt;
        result
            .affected_ids
            .iter()
            .filter(|id| {
                let parent = world.entity_for(id).and_then(|e| world.parent_of(e));
                parent
                    .and_then(|parent| world.stable_id_of(parent))
                    .is_none_or(|parent| !result.affected_ids.iter().any(|it| it == parent))
            })
            .cloned()
            .collect()
    };
    state.scene.select_objects(&copies);
    copies
}

/// Duplicate every selected object and select the copies (the last one the
/// primary). Returns the copies.
pub(crate) fn duplicate_selection(state: &mut LevelEditorState) -> Vec<String> {
    use crate::commands::{execute_command, SceneCommand};
    if state.scene.refuse_duplicate_of_sub_objects() {
        return Vec::new();
    }
    let mut copies = Vec::new();
    for id in selection_roots(state) {
        let copy = execute_command(
            state,
            SceneCommand::DuplicateObject {
                source_id: id,
                count: 1,
                position_offset: None,
            },
        )
        .affected_ids
        .last()
        .cloned();
        copies.extend(copy);
    }
    if !copies.is_empty() {
        state.scene.select_objects(&copies);
    }
    copies
}

/// The hierarchy header's trash button: deletes the primary selection, or what is selected
/// inside it, as [`delete_selection`] does.
pub(crate) fn delete_primary(state: &mut LevelEditorState) {
    use crate::commands::{execute_command, SceneCommand};
    if state.scene.delete_selected_sub_objects().is_some() {
        return;
    }
    if let Some(id) = state.scene.selected_object() {
        execute_command(state, SceneCommand::RemoveObject { id });
    }
}

/// Every folder in the level as `(id, path)`, sorted by path, for a
/// "Move to folder" menu.
pub(crate) fn folder_choices(state: &LevelEditorState) -> Vec<(String, String)> {
    let world = state.scene.world();
    let (objects, _) = crate::scene_edit::objects::get_hierarchy_projection(&world);
    drop(world);
    let names: std::collections::HashMap<&str, &str> = objects
        .iter()
        .map(|object| (object.id.as_str(), object.name.as_str()))
        .collect();
    let parents: std::collections::HashMap<&str, &str> = objects
        .iter()
        .flat_map(|object| {
            object
                .children
                .iter()
                .map(move |child| (child.as_str(), object.id.as_str()))
        })
        .collect();
    let mut folders: Vec<(String, String)> = objects
        .iter()
        .filter(|object| matches!(object.object_type, ObjectType::Folder))
        .map(|object| {
            let mut path = vec![object.name.as_str()];
            let mut at = parents.get(object.id.as_str());
            while let Some(parent) = at {
                path.push(names.get(parent).copied().unwrap_or_default());
                at = parents.get(parent);
            }
            path.reverse();
            (object.id.clone(), path.join(" / "))
        })
        .collect();
    folders.sort_by(|a, b| a.1.cmp(&b.1));
    folders
}

/// Put the selected objects into a new folder, placed under the first
/// object's parent, and select the folder. Objects under another selected
/// object travel with it, and class-generated children are left alone.
/// Returns whether a folder was made.
pub(crate) fn group_selection_into_folder(state: &mut LevelEditorState) -> bool {
    use crate::commands::{execute_command, SceneCommand};
    use engine_backend::scene::SceneWorldExt;

    let roots = selection_roots(state);
    let Some(first) = roots.first().cloned() else {
        return false;
    };
    let parent_id = ancestors(state, &first).into_iter().next();

    // The folder sits at the centre of what it holds, so its gizmo is on the
    // group. Reparenting keeps each object's place in the world, so nothing
    // jumps; from then on moving the folder moves them. The folder's own
    // transform is relative to its parent, like any object's.
    let mut transform = crate::scene_edit::Transform::default();
    {
        use engine_backend::scene::hierarchy_transform::{local_for_world, world_transform_of};
        let world = state.scene.world();
        let positions: Vec<[f64; 3]> = roots
            .iter()
            .filter_map(|id| world.entity_for(id))
            .filter_map(|entity| world_transform_of(&world, entity))
            .map(|pose| pose.position)
            .collect();
        if !positions.is_empty() {
            let n = positions.len() as f64;
            let mut centre = engine_backend::scene::TransformValue::default();
            for axis in 0..3 {
                centre.position[axis] = positions.iter().map(|p| p[axis]).sum::<f64>() / n;
            }
            let parent = parent_id.as_deref().and_then(|id| world.entity_for(id));
            transform = local_for_world(&world, parent, &centre).into();
        }
    }

    let created = execute_command(
        state,
        SceneCommand::AddObject {
            data: SceneObjectData {
                id: String::new(),
                name: "New Folder".to_string(),
                object_type: ObjectType::Folder,
                transform,
                visible: true,
                locked: false,
                parent: None,
                children: vec![],
                scene_path: String::new(),
                props: Default::default(),
                component_instances: None,
            },
            parent_id,
        },
    );
    let Some(folder) = created.affected_ids.first().cloned() else {
        return false;
    };
    for id in roots {
        execute_command(
            state,
            SceneCommand::ReparentObject {
                id,
                new_parent_id: Some(folder.clone()),
            },
        );
    }
    state.hierarchy.expanded_objects.insert(folder.clone());
    state.hierarchy.selection_anchor = Some(folder.clone());
    state.scene.select_object(Some(folder));
    true
}

/// `id` and every object under it, for the subtree actions.
fn subtree_ids(state: &LevelEditorState, id: &str) -> Vec<String> {
    use engine_backend::scene::SceneWorldExt;
    let world = state.scene.world();
    let Some(root) = world.entity_for(id) else {
        return Vec::new();
    };
    std::iter::once(root)
        .chain(world.descendants_of(Some(root)))
        .filter_map(|entity| world.stable_id_of(entity).map(str::to_string))
        .collect()
}

impl HierarchyItem for SceneObjectItem {
    type Id = String;
    type DragPayload = HierarchyDragPayload;

    fn id(&self) -> Self::Id {
        self.object.id.clone()
    }

    fn name(&self) -> String {
        self.object.name.clone()
    }

    fn icon(&self) -> IconName {
        if self.class_role == ClassRole::Root {
            return IconName::Code;
        }
        if self.object.icon_asset.is_some() {
            return IconName::Image;
        }
        if let Some((icon, _)) = &self.object.kind_icon {
            return icon.clone();
        }
        HierarchyPanel::get_icon_for_object_type(self.object.object_type)
    }

    fn icon_color<V>(&self, cx: &Context<V>) -> Hsla
    where
        V: Render,
    {
        // A row not shown in the viewport is dimmed.
        if !self.object.visible || self.object.hidden_by_parent {
            return cx.theme().muted_foreground;
        }
        match self.class_role {
            ClassRole::Root => return cx.theme().primary,
            ClassRole::Owned | ClassRole::Instanced | ClassRole::Closed => {
                return cx.theme().muted_foreground;
            }
            ClassRole::None => {}
        }
        if self.object.icon_asset.is_some() {
            return tree_colors::DOC_TEAL;
        }
        if let Some((_, color)) = &self.object.kind_icon {
            return *color;
        }
        HierarchyPanel::get_icon_color_for_type(self.object.object_type, cx)
    }

    fn children_ids(&self) -> Vec<Self::Id> {
        self.object.children.clone()
    }

    fn is_selected(&self) -> bool {
        self.is_selected
    }

    fn create_drag_payload(&self) -> Self::DragPayload {
        HierarchyDragPayload {
            object_id: self.object.id.clone(),
            object_name: self.object.name.clone(),
        }
    }

    fn drag_drop_id(&self) -> String {
        format!("hierarchy-{}", self.object.id)
    }

    fn extra_row_content<V>(&self, cx: &mut Context<V>) -> Option<AnyElement>
    where
        V: Render,
    {
        if self.class_role == ClassRole::Closed {
            let text = t!("LevelEditor.RegionsPanel.Closed").into_owned();
            let color = cx.theme().muted_foreground;
            return Some(
                div()
                    .text_xs()
                    .text_color(color)
                    .child(text)
                    .into_any_element(),
            );
        }
        let visibility_id = self.object.id.clone();
        let visibility_state = self.state_arc.clone();
        let is_visible = self.object.visible;
        let hidden_by_parent = self.object.hidden_by_parent;

        let duplicate_id = self.object.id.clone();
        let duplicate_state = self.state_arc.clone();
        let delete_id = self.object.id.clone();
        let delete_state = self.state_arc.clone();

        let visibility_button = Button::new(format!("scene-visibility-{}", visibility_id))
            .ghost()
            .xsmall()
            .icon(if is_visible && !hidden_by_parent {
                IconName::Eye
            } else {
                IconName::EyeOff
            })
            .tooltip(if hidden_by_parent {
                "Hidden by a parent (click to hide this object itself too)"
            } else if is_visible {
                "Hide object"
            } else {
                "Show object"
            })
            .on_click(move |_, _, cx| {
                use crate::commands::{execute_command, SceneCommand};
                let mut state = visibility_state.write();
                let found = {
                    let world = state.scene.world();
                    crate::scene_edit::objects::get_object(&world, &visibility_id)
                };
                if let Some(mut obj) = found {
                    obj.visible = !obj.visible;
                    execute_command(&mut state, SceneCommand::UpdateObject { data: obj });
                }
                drop(state);
                cx.stop_propagation();
            });

        let duplicate_button = Button::new(format!("scene-duplicate-{}", duplicate_id))
            .ghost()
            .xsmall()
            .icon(IconName::Copy)
            .tooltip("Duplicate object")
            .on_click(move |_, _, cx| {
                let mut state = duplicate_state.write();
                crate::commands::duplicate_and_select(&mut state, &duplicate_id);
                drop(state);
                cx.stop_propagation();
            });

        let delete_button = Button::new(format!("scene-delete-{}", delete_id))
            .ghost()
            .xsmall()
            .icon(IconName::Trash)
            .tooltip("Delete object")
            .on_click(move |_, _, cx| {
                use crate::commands::{execute_command, SceneCommand};
                let mut state = delete_state.write();
                execute_command(
                    &mut state,
                    SceneCommand::RemoveObject {
                        id: delete_id.clone(),
                    },
                );
                drop(state);
                cx.stop_propagation();
            });

        let badge = |text: &'static str, cx: &mut Context<V>| {
            div()
                .px_1()
                .rounded(px(3.0))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .border_1()
                .border_color(cx.theme().border)
                .child(text)
        };
        let others = self.others.clone();
        let row = h_flex()
            .gap_0p5()
            .children(
                others
                    .into_iter()
                    .map(|color| div().size(px(8.0)).rounded_full().bg(rgb(color))),
            )
            .when(
                self.movability == Some(helio_component::components::ObjectMovability::Static),
                |row| row.child(badge("static", cx)),
            );
        Some(match self.class_role {
            // Class-owned children come and go with their class: no
            // duplicate/delete of their own.
            ClassRole::Owned => row
                .child(badge("class-owned", cx))
                .child(visibility_button)
                .into_any_element(),
            ClassRole::Closed => row.into_any_element(),
            // Content of a shown level comes and goes with the display that shows it.
            ClassRole::Instanced => row
                .child(badge("level instance", cx))
                .child(visibility_button)
                .into_any_element(),
            ClassRole::Root => row
                .child(badge("class", cx))
                .child(visibility_button)
                .child(duplicate_button)
                .child(delete_button)
                .into_any_element(),
            ClassRole::None => row
                .child(visibility_button)
                .child(duplicate_button)
                .child(delete_button)
                .into_any_element(),
        })
    }

    fn build_context_menu(
        &self,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        use crate::commands::{execute_command, SceneCommand};

        if matches!(self.class_role, ClassRole::Owned | ClassRole::Instanced) {
            return menu;
        }
        if self.class_role == ClassRole::Closed {
            let (state, id) = (self.state_arc.clone(), self.object.id.clone());
            let label = t!("LevelEditor.RegionsPanel.OpenRegion").into_owned();
            return menu.menu_handler_with_icon(label, IconName::Folder, move |window, cx| {
                let regions = {
                    let state = state.read();
                    let world = state.scene.world();
                    crate::scene_edit::split_files::closed_regions_of(
                        &world,
                        std::slice::from_ref(&id),
                    )
                };
                crate::ui::regions::open(state.clone(), regions, window, cx);
            });
        }
        let is_rigid_frame = {
            use engine_backend::scene::SceneWorldExt;
            let state = self.state_arc.read();
            let world = state.scene.world();
            world.entity_for(&self.object.id).is_some_and(|entity| {
                world
                    .get::<engine_backend::scene::frames::RigidFrame>(entity)
                    .is_some()
            })
        };
        let duplicate_id = self.object.id.clone();
        let delete_id = self.object.id.clone();
        let duplicate_state = self.state_arc.clone();
        let delete_state = self.state_arc.clone();
        // "Mark selection Static": the object and everything under
        // it, one undo step. Objects with no mesh or light are skipped.
        let set_movability = |movability: helio_component::components::ObjectMovability| {
            let id = self.object.id.clone();
            let state_arc = self.state_arc.clone();
            move |_: &mut Window, _: &mut App| {
                let mut state = state_arc.write();
                let ids = subtree_ids(&state, &id);
                execute_command(&mut state, SceneCommand::SetMovability { ids, movability });
            }
        };
        use helio_component::components::ObjectMovability;

        let menu = menu
            .menu_handler_with_icon(
                "Mark Static (with children)",
                IconName::Pin,
                set_movability(ObjectMovability::Static),
            )
            .menu_handler_with_icon(
                "Mark Movable (with children)",
                IconName::Drag,
                set_movability(ObjectMovability::Movable),
            )
            .separator()
            // A rigid frame draws its contents through one matrix: moving it costs
            // nothing per member. An ordinary group composes its members instead.
            .menu_handler_with_icon(
                if is_rigid_frame {
                    "Make Ordinary Group"
                } else {
                    "Make Rigid Frame"
                },
                IconName::Box,
                {
                    let id = self.object.id.clone();
                    let state_arc = self.state_arc.clone();
                    move |_: &mut Window, _: &mut App| {
                        let mut state = state_arc.write();
                        let found = {
                            let world = state.scene.world();
                            crate::scene_edit::objects::get_object(&world, &id)
                        };
                        if let Some(mut obj) = found {
                            if is_rigid_frame {
                                obj.props.remove(engine_backend::scene::frames::FRAME_PROP);
                            } else {
                                obj.props.insert(
                                    engine_backend::scene::frames::FRAME_PROP.to_string(),
                                    serde_json::Value::Bool(true),
                                );
                            }
                            execute_command(&mut state, SceneCommand::UpdateObject { data: obj });
                        }
                    }
                },
            )
            .when(
                {
                    let state = self.state_arc.read();
                    let selection = state.scene.selected_objects();
                    selection.len() > 1 && selection.contains(&self.object.id)
                },
                |menu| {
                    let group_state = self.state_arc.clone();
                    menu.menu_handler_with_icon(
                        "Group into Folder",
                        IconName::FolderPlus,
                        move |_, _| {
                            group_selection_into_folder(&mut group_state.write());
                        },
                    )
                    .separator()
                },
            );
        let menu =
            crate::ui::selection::select_submenu(menu, window, cx, &self.state_arc).separator();
        // Not for a placed class: a class cannot contain another one.
        let menu = menu.when(self.class_role != ClassRole::Root, |menu| {
            let (state, id) = (self.state_arc.clone(), self.object.id.clone());
            let label = t!("LevelEditor.Selection.CreateClass").into_owned();
            menu.menu_handler_with_icon(label, IconName::Code, move |_, cx| {
                let ids = {
                    let state = state.read();
                    if state.scene.selected_objects().contains(&id) {
                        selection_roots(&state)
                    } else {
                        vec![id.clone()]
                    }
                };
                crate::ui::new_class::create_class_from(state.clone(), ids, cx);
            })
        });
        menu.menu_handler_with_icon("Duplicate", IconName::Copy, move |_, app| {
            let _ = app;
            let mut state = duplicate_state.write();
            crate::commands::duplicate_and_select(&mut state, &duplicate_id);
        })
        .menu_handler_with_icon("Delete", IconName::Trash, move |_, app| {
            let _ = app;
            let mut state = delete_state.write();
            execute_command(
                &mut state,
                SceneCommand::RemoveObject {
                    id: delete_id.clone(),
                },
            );
        })
    }

    fn on_click_custom(&self) -> Option<Arc<dyn Fn()>> {
        if self.is_folder {
            // Folders use expand/collapse instead of selection
            None
        } else {
            None
        }
    }
}

/// Hierarchy Panel - Scene outliner showing all objects in a tree structure
pub struct HierarchyPanel {
    /// The world's journals for what the rows are built from
    /// ([`crate::scene_edit::objects::HierarchyWatch`]); `None` until the
    /// first poll.
    watch: Option<crate::scene_edit::objects::HierarchyWatch>,
    /// Changes polled but not yet applied to the rows.
    pending: crate::scene_edit::objects::HierarchyChanges,
    /// The undo history's revision the rows were built at: edits to a
    /// component's fields (a mesh's movability) reach a row only this way.
    history_revision: Option<u64>,
    /// [`split_files::regions_revision`] the rows were built at: closed objects
    /// have rows and are not in the world.
    ///
    /// [`split_files::regions_revision`]: crate::scene_edit::split_files::regions_revision
    regions_revision: Option<u64>,
    /// The other participants' selection the rows were built with.
    remote_seen: Vec<(u32, Vec<collab::ObjectId>)>,
    /// Whether the rows have been built at all.
    built: bool,
    /// Shared with the tree each render (no per-frame copy of every row, #1895).
    cached_items: Arc<[SceneObjectItem]>,
    cached_root_ids: Arc<[String]>,
    /// The tree's rows as one persistent `gpui::list` (the list the
    /// properties panel uses): it keeps its scroll position and measured row
    /// heights across renders, and builds only the rows on screen.
    list_state: HierarchyListState<String>,
    /// The expanded set the tree was last shown with, shared with its
    /// `is_expanded` callback.
    expanded: Rc<HashSet<String>>,
    /// Changes whenever the rows are rebuilt or the expanded set changes:
    /// the tree's content key, so a render that changes neither (each
    /// frame of a panel resize) reuses the flattened rows.
    tree_generation: u64,
}

/// Rows for the objects in closed regions, each where it is among its siblings.
pub(crate) fn add_closed(
    world: &pulsar_scenedb::World,
    rows: &mut Vec<crate::scene_edit::objects::HierarchyObjectProjection>,
    roots: &mut Vec<String>,
) {
    use engine_backend::scene::SiblingIndex;
    let closed = crate::scene_edit::split_files::closed_objects(world);
    if closed.is_empty() {
        return;
    }
    let mut children: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut top = Vec::new();
    for (id, object) in &closed {
        match object.parent.as_ref().filter(|it| closed.contains_key(*it)) {
            Some(parent) => children.entry(parent.clone()).or_default().push(id.clone()),
            None => top.push(id.clone()),
        }
    }
    let place = |id: &String| closed.get(id).map_or(0, |object| object.place);
    top.sort_by_key(place);
    let entities: std::collections::HashMap<&str, _> = rows
        .iter()
        .filter_map(|row| Some((row.id.as_str(), row.entity?)))
        .collect();
    let of_open = |id: &String| {
        let entity = entities.get(id.as_str())?;
        world.get::<SiblingIndex>(*entity).map(|place| place.0)
    };
    // The open ones keep their order, whatever it is.
    let mut top = top.into_iter().peekable();
    let mut merged = Vec::with_capacity(roots.len() + top.len());
    for root in std::mem::take(roots) {
        if let Some(open) = of_open(&root) {
            merged.extend(std::iter::from_fn(|| top.next_if(|id| place(id) < open)));
        }
        merged.push(root);
    }
    merged.extend(top);
    *roots = merged;
    for (id, object) in &closed {
        let mut children = children.remove(id).unwrap_or_default();
        children.sort_by_key(place);
        rows.push(crate::scene_edit::objects::HierarchyObjectProjection {
            entity: None,
            id: id.clone(),
            name: object.name.clone(),
            object_type: object.object_type,
            visible: true,
            hidden_by_parent: false,
            children,
            icon_asset: None,
            kind_icon: None,
        });
    }
}

impl HierarchyPanel {
    pub fn new() -> Self {
        Self {
            watch: None,
            pending: Default::default(),
            history_revision: None,
            regions_revision: None,
            remote_seen: Vec::new(),
            built: false,
            cached_items: Arc::from([]),
            cached_root_ids: Arc::from([]),
            list_state: HierarchyListState::new(),
            expanded: Rc::default(),
            tree_generation: 0,
        }
    }

    /// Collect what changed since the last poll, and say whether the panel
    /// must render to show it. Cheap enough for every frame: it reads only
    /// the journal entries written since the last poll, so a frame in which
    /// only transforms changed (a gizmo drag) costs nothing.
    pub fn poll_changes(&mut self, state: &LevelEditorState) -> bool {
        let world = state.scene.world();
        let changes = match &mut self.watch {
            Some(watch) => watch.poll(&world),
            None => {
                self.watch = Some(crate::scene_edit::objects::HierarchyWatch::new(&world));
                crate::scene_edit::objects::HierarchyChanges {
                    structure: true,
                    selection: true,
                }
            }
        };
        let regions = Some(crate::scene_edit::split_files::regions_revision(&world));
        drop(world);
        let history = plugin_editor_api::undo::lock(state.scene.history()).revision();
        let edited = self.history_revision != Some(history);
        self.history_revision = Some(history);
        let opened = self.regions_revision != regions;
        self.regions_revision = regions;
        self.pending.structure |= changes.structure || edited || opened;
        self.pending.selection |= changes.selection;
        let remote = remote_selection(state);
        if remote != self.remote_seen {
            self.remote_seen = remote;
            self.pending.selection = true;
        }
        // A loading level changes every frame, and rebuilding the rows holds
        // the scene for a pass over every object. The changes stay pending
        // and show when the load ends.
        let loading = state.editor_loading.snapshot().is_some();
        !loading && (!self.built || self.pending.structure || self.pending.selection)
    }

    fn refresh_cache(
        &mut self,
        state: &LevelEditorState,
        state_arc: &Arc<parking_lot::RwLock<LevelEditorState>>,
    ) {
        let _scope = gpui::render_stats::scope("hierarchy: refresh cache");
        self.poll_changes(state);
        if state.editor_loading.snapshot().is_some() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        if self.built && !pending.structure && !pending.selection {
            return;
        }

        let remote = remote_selection(state);
        use engine_backend::scene::SceneWorldExt;
        let world = state.scene.world();
        let selected: HashSet<String> = world
            .selection()
            .into_iter()
            .filter_map(|entity| world.stable_id_of(entity).map(str::to_string))
            .collect();

        if self.built && !pending.structure {
            // Only the selection moved: flip the flags, keep every row.
            drop(world);
            let _flags_scope = gpui::render_stats::scope("hierarchy: selection flags");
            for item in Arc::make_mut(&mut self.cached_items) {
                item.is_selected = selected.contains(&item.object.id);
                item.others = remote_colors(&remote, &item.object.id);
            }
            return;
        }

        let _snapshot_scope = gpui::render_stats::scope("hierarchy: ECS snapshot");
        let (mut all_objects, mut root_ids) =
            crate::scene_edit::objects::get_hierarchy_projection(&world);
        add_closed(&world, &mut all_objects, &mut root_ids);
        drop(_snapshot_scope);
        self.cached_items = all_objects
            .into_iter()
            .map(|obj| {
                let is_selected = selected.contains(&obj.id);
                let is_folder = matches!(obj.object_type, ObjectType::Folder);
                // By entity: an id lookup (`entity_for`) scans every object,
                // which per row made this rebuild O(n²).
                let entity = obj.entity;
                let class_role = if entity.is_none() {
                    ClassRole::Closed
                } else if entity.is_some_and(|it| pulsar_class::world::is_class_root(&world, it)) {
                    ClassRole::Root
                } else if entity
                    .is_some_and(|it| pulsar_class::world::is_generated_child(&world, it))
                {
                    ClassRole::Owned
                } else if entity
                    .is_some_and(|it| engine_backend::scene::level_instances::is_member(&world, it))
                {
                    ClassRole::Instanced
                } else {
                    ClassRole::None
                };
                let movability = entity
                    .and_then(|it| helio_component::components::object_movability(&world, it));
                let obj_id = obj.id.clone();
                SceneObjectItem {
                    object: Rc::new(obj),
                    state_arc: state_arc.clone(),
                    is_selected,
                    is_folder,
                    class_role,
                    movability,
                    others: remote_colors(&remote, &obj_id),
                }
            })
            .collect();
        drop(world);
        self.cached_root_ids = root_ids.into();
        self.built = true;
        self.tree_generation += 1;
    }

    pub fn render<V>(
        &mut self,
        state: &LevelEditorState,
        state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
        mailbox: Option<HelioEditorMailbox>,
        wrapper_entity: WeakEntity<V>,
        add_button: AnyElement,
        cx: &mut Context<V>,
    ) -> impl IntoElement
    where
        V: 'static + EventEmitter<PanelEvent> + Render,
    {
        self.refresh_cache(state, &state_arc);
        let items = self.cached_items.clone();

        // Root-level objects (those without parents)
        let root_ids = self.cached_root_ids.clone();

        // A snapshot of the expanded set: the tree asks once per item, and a
        // lock per item made every render (each frame of a panel resize)
        // take the state lock n times.
        if *self.expanded != state.hierarchy.expanded_objects {
            self.expanded = Rc::new(state.hierarchy.expanded_objects.clone());
            self.tree_generation += 1;
        }
        let expanded = self.expanded.clone();
        let state_arc_for_toggle = state_arc.clone();
        let wrapper_for_toggle = wrapper_entity.clone();
        let state_arc_for_select = state_arc.clone();
        let wrapper_for_select = wrapper_entity.clone();
        let state_arc_for_drop = state_arc.clone();
        let wrapper_for_drop = wrapper_entity.clone();

        // Header buttons
        let header_buttons = vec![
            add_button,
            {
                let state_clone = state_arc.clone();
                let mailbox = mailbox.clone();
                Button::new("add_folder")
                    .icon(IconName::FolderPlus)
                    .ghost()
                    .xsmall()
                    .tooltip(t!("LevelEditor.Hierarchy.AddFolder"))
                    .on_click(move |_, _, _| {
                        use crate::commands::{execute_command, SceneCommand};
                        use crate::scene_edit::{ObjectType, SceneObjectData};
                        let transform = editor_camera_spawn_transform(mailbox.as_ref());
                        let mut state = state_clone.write();
                        execute_command(
                            &mut state,
                            SceneCommand::AddObject {
                                data: SceneObjectData {
                                    id: String::new(),
                                    name: "New Folder".to_string(),
                                    object_type: ObjectType::Folder,
                                    transform,
                                    visible: true,
                                    locked: false,
                                    parent: None,
                                    children: vec![],
                                    scene_path: String::new(),
                                    props: Default::default(),
                                    component_instances: None,
                                },
                                parent_id: None,
                            },
                        );
                    })
                    .into_any_element()
            },
            {
                let state_clone = state_arc.clone();
                let wrapper = wrapper_entity.clone();
                Button::new("group_selection")
                    .icon(IconName::Folder)
                    .ghost()
                    .xsmall()
                    .tooltip("Group selection into folder (ctrl/shift-click to select several)")
                    .on_click(move |_, _, cx| {
                        group_selection_into_folder(&mut state_clone.write());
                        if let Some(wrapper) = wrapper.upgrade() {
                            cx.notify(wrapper.entity_id());
                        }
                    })
                    .into_any_element()
            },
            {
                let state_clone = state_arc.clone();
                Button::new("delete_object")
                    .icon(IconName::Trash)
                    .ghost()
                    .xsmall()
                    .tooltip(t!("LevelEditor.Hierarchy.DeleteSelected"))
                    .on_click(move |_, _, _| delete_primary(&mut state_clone.write()))
                    .into_any_element()
            },
        ];

        let config = HierarchyConfig {
            items,
            root_ids,
            layout: HierarchyLayout::Panel,

            // Panel header
            title: Some(t!("LevelEditor.Hierarchy.Title").to_string()),
            header_buttons,

            // Root drop zone - NOTE: This callback doesn't have access to cx, so it still uses RwLock
            root_drop_zone: Some((
                "Root".to_string(),
                Arc::new(move |payload: HierarchyDragPayload| {
                    use crate::commands::{execute_command, SceneCommand};
                    let mut state = state_arc.write();
                    execute_command(
                        &mut state,
                        SceneCommand::ReparentObject {
                            id: payload.object_id,
                            new_parent_id: None,
                        },
                    );
                }),
            )),

            // Widget config (not used in Panel mode)
            widget_title: None,
            widget_icon: None,
            widget_add_button: None,
            empty_message: String::new(),

            // Drag-and-drop options
            disable_nesting: false, // Allow full nesting in hierarchy

            // Callbacks
            is_expanded: Arc::new(move |id: &String| expanded.contains(id)),
            on_toggle_expand: Arc::new(move |id: &String, _window, cx| {
                let id = id.clone();
                let state = state_arc_for_toggle.clone();
                let wrapper = wrapper_for_toggle.clone();
                cx.defer(move |cx| {
                    let mut state = state.write();
                    if state.hierarchy.is_object_expanded(&id) {
                        state.hierarchy.expanded_objects.remove(&id);
                    } else {
                        state.hierarchy.expanded_objects.insert(id);
                    }
                    drop(state);
                    if let Some(wrapper) = wrapper.upgrade() {
                        cx.notify(wrapper.entity_id());
                    }
                });
            }),
            on_select: Arc::new(move |id: &String, window, cx| {
                let id = id.clone();
                let modifiers = window.modifiers();
                let state = state_arc_for_select.clone();
                let wrapper = wrapper_for_select.clone();
                cx.defer(move |cx| {
                    {
                        let mut guard = state.write();
                        apply_row_selection(&mut guard, &id, &modifiers);
                    }
                    if let Some(wrapper) = wrapper.upgrade() {
                        cx.notify(wrapper.entity_id());
                    }
                });
            }),
            on_drop: Arc::new(
                move |payload: HierarchyDragPayload,
                      target_id: &String,
                      modifiers: &Modifiers,
                      _window,
                      cx| {
                    use crate::commands::{execute_command, SceneCommand};
                    if payload.object_id == *target_id {
                        return;
                    }
                    let object_id = payload.object_id.clone();
                    let target_id = target_id.clone();
                    let mods = *modifiers;
                    let state = state_arc_for_drop.clone();
                    let wrapper = wrapper_for_drop.clone();

                    cx.defer(move |cx| {
                        let mut state = state.write();
                        if mods.shift {
                            execute_command(
                                &mut state,
                                SceneCommand::ReparentObject {
                                    id: object_id,
                                    new_parent_id: None,
                                },
                            );
                        } else if mods.alt {
                            // Alt-drop swaps places with the sibling dropped on: one undo step,
                            // replicated in a shared session.
                            execute_command(
                                &mut state,
                                SceneCommand::SwapSiblings {
                                    id: object_id,
                                    other: target_id.clone(),
                                },
                            );
                        } else {
                            let result = execute_command(
                                &mut state,
                                SceneCommand::ReparentObject {
                                    id: object_id,
                                    new_parent_id: Some(target_id.clone()),
                                },
                            );
                            if result.changed {
                                state.hierarchy.expanded_objects.insert(target_id);
                            }
                        }
                        drop(state);
                        if let Some(wrapper) = wrapper.upgrade() {
                            cx.notify(wrapper.entity_id());
                        }
                    });
                },
            ),
        };

        HierarchicalTreeView::new(config)
            .with_list_state(self.list_state.clone(), self.tree_generation)
            .render(cx)
    }

    pub fn get_icon_for_object_type(object_type: ObjectType) -> IconName {
        match object_type {
            ObjectType::Camera => IconName::Camera,
            ObjectType::Folder => IconName::Folder,
            ObjectType::Empty => IconName::Circle,
            ObjectType::Blueprint => IconName::Code,
        }
    }

    pub fn get_icon_color_for_type<V>(object_type: ObjectType, cx: &Context<V>) -> Hsla
    where
        V: Render,
    {
        match object_type {
            ObjectType::Camera => tree_colors::CODE_BLUE,
            ObjectType::Folder => tree_colors::FOLDER,
            ObjectType::Empty => cx.theme().muted_foreground,
            ObjectType::Blueprint => tree_colors::CODE_BLUE,
        }
    }
}

/// Put hierarchy-created scene objects at the live editor camera position.
/// The camera pose is read only when the user clicks, so moving the camera
/// while the hierarchy is open does not leave newly created objects at a
/// stale position.
pub(crate) fn editor_camera_spawn_transform(
    mailbox: Option<&HelioEditorMailbox>,
) -> crate::scene_edit::Transform {
    let mut transform = crate::scene_edit::Transform::default();
    if let Some(mailbox) = mailbox {
        transform.position = mailbox.camera().position;
    }
    transform
}

use ui::dock::PanelEvent;

/// What the other participants of a shared session have selected: `(color, objects)`.
fn remote_selection(state: &LevelEditorState) -> Vec<(u32, Vec<collab::ObjectId>)> {
    state
        .scene
        .collab
        .as_ref()
        .map(|c| {
            c.lock()
                .selections()
                .into_iter()
                .map(|(_, color, sel)| (color, sel))
                .collect()
        })
        .unwrap_or_default()
}

/// The colors of the participants in `remote` who selected `id`.
fn remote_colors(remote: &[(u32, Vec<collab::ObjectId>)], id: &str) -> Vec<u32> {
    if remote.is_empty() {
        return Vec::new();
    }
    let key = engine_collaboration::selection_key(id);
    remote
        .iter()
        .filter(|(_, sel)| sel.contains(&key))
        .map(|(color, _)| *color)
        .collect()
}
