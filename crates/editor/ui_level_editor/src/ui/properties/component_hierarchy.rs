//! Component Hierarchy Panel
//!
//! A tree view showing components attached to an object, using the generic hierarchical list.
//! Supports drag-and-drop reordering and nesting of components.
//!
//! ## Drag and Drop Controls
//! - **Drag onto component** - Nest the dragged component as a child (reparent)
//! - **Alt+Drag** - Reorder components at the same hierarchy level
//! - **Shift+Drag** - Remove parent (un-nest to root level)
//! - **Click chevron** - Expand/collapse components with children

use crate::commands::{execute_command, SceneCommand};
use crate::state::LevelEditorState;
use engine_backend::ComponentInstance;
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::sync::Arc;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::popup_menu::PopupMenu,
    ActiveTheme, HierarchicalTreeView, HierarchyConfig, HierarchyItem, HierarchyLayout, IconName,
    Sizable,
};

// ── Drag Payload ──────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct ComponentDragPayload {
    pub object_id: String,
    pub component_index: usize,
    pub component_name: String,
}

impl Render for ComponentDragPayload {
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
            .child(self.component_name.clone())
    }
}

// ── Component Item ────────────────────────────────────────────────────────────

#[derive(Clone)]
struct ComponentItem {
    index: usize,
    instance: ComponentInstance,
    object_id: String,
    state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    selected: bool,
    children_indices: Vec<usize>,
}

impl HierarchyItem for ComponentItem {
    type Id = usize;
    type DragPayload = ComponentDragPayload;

    fn id(&self) -> Self::Id {
        self.index
    }

    fn name(&self) -> String {
        if self.instance.enabled {
            self.instance.class_name.clone()
        } else {
            format!("{} (Disabled)", self.instance.class_name)
        }
    }

    fn icon(&self) -> IconName {
        IconName::Component
    }

    fn icon_color<V>(&self, _cx: &Context<V>) -> Hsla
    where
        V: Render,
    {
        use ui::hierarchical_tree::tree_colors;
        if self.instance.enabled {
            tree_colors::CODE_PURPLE
        } else {
            tree_colors::CODE_PURPLE.opacity(0.5)
        }
    }

    fn children_ids(&self) -> Vec<Self::Id> {
        self.children_indices.clone()
    }

    fn is_selected(&self) -> bool {
        self.selected
    }

    fn create_drag_payload(&self) -> Self::DragPayload {
        ComponentDragPayload {
            object_id: self.object_id.clone(),
            component_index: self.index,
            component_name: self.instance.class_name.clone(),
        }
    }

    fn drag_drop_id(&self) -> String {
        format!("comp-{}-{}", self.object_id, self.index)
    }

    fn extra_row_content<V>(&self, _cx: &mut Context<V>) -> Option<AnyElement>
    where
        V: Render,
    {
        let toggle_object_id = self.object_id.clone();
        let index = self.index;
        let toggle_state = self.state_arc.clone();
        let enabled = self.instance.enabled;

        let toggle_button = Button::new(format!("component-toggle-{}-{}", toggle_object_id, index))
            .ghost()
            .xsmall()
            .icon(if enabled {
                IconName::Check
            } else {
                IconName::Close
            })
            .tooltip(if enabled {
                t!("LevelEditor.Properties.DisableComponent")
            } else {
                t!("LevelEditor.Properties.EnableComponent")
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                execute_command(
                    &mut toggle_state.write(),
                    SceneCommand::SetComponentEnabled {
                        id: toggle_object_id.clone(),
                        component_index: index,
                        enabled: !enabled,
                    },
                );
            });

        Some(h_flex().gap_1().child(toggle_button).into_any_element())
    }

    fn build_context_menu(
        &self,
        menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let duplicate_object_id = self.object_id.clone();
        let duplicate_index = self.index;
        let duplicate_state = self.state_arc.clone();
        let delete_object_id = self.object_id.clone();
        let delete_index = self.index;
        let delete_state = self.state_arc.clone();

        menu.menu_handler_with_icon(
            t!("LevelEditor.Hierarchy.Duplicate"),
            IconName::Copy,
            move |_, app| {
                let _ = app;
                execute_command(
                    &mut duplicate_state.write(),
                    SceneCommand::DuplicateComponent {
                        id: duplicate_object_id.clone(),
                        component_index: duplicate_index,
                    },
                );
            },
        )
        .menu_handler_with_icon(
            t!("LevelEditor.Hierarchy.Delete"),
            IconName::Trash,
            move |_, app| {
                let _ = app;
                let mut state = delete_state.write();
                execute_command(
                    &mut state,
                    SceneCommand::RemoveComponent {
                        id: delete_object_id.clone(),
                        component_index: delete_index,
                    },
                );
                // Indices past the removed one shift down: drop the selection.
                state.hierarchy.selected_component = None;
            },
        )
    }
}

// ── Component Hierarchy Panel ─────────────────────────────────────────────────

/// Component Hierarchy - Shows all components in a tree structure
/// Every edit it offers is a `SceneCommand`, so each is one undo step.
pub struct ComponentHierarchyPanel {
    object_id: String,
}

impl ComponentHierarchyPanel {
    pub fn new(object_id: String) -> Self {
        Self { object_id }
    }

    /// Get the parent index of a component from its data
    fn get_parent_index(component: &ComponentInstance) -> Option<usize> {
        component
            .data
            .get("__parent_index")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
    }

    /// Get child components of a given component index
    fn get_children(components: &[ComponentInstance], parent_index: usize) -> Vec<usize> {
        components
            .iter()
            .enumerate()
            .filter_map(|(idx, comp)| {
                if Self::get_parent_index(comp) == Some(parent_index) {
                    Some(idx)
                } else {
                    None
                }
            })
            .collect()
    }

    /// Build component items from raw component instances
    fn build_items(
        &self,
        components: &[ComponentInstance],
        selected_component: Option<usize>,
        state_arc: &Arc<parking_lot::RwLock<LevelEditorState>>,
    ) -> Vec<ComponentItem> {
        // A facade's members are the facade, to the user: not listed.
        let facades = super::object_type_fields::property_renderer::facade_members(components);
        components
            .iter()
            .enumerate()
            .map(|(idx, instance)| {
                let mut children_indices = Self::get_children(components, idx);
                if let Some(members) = facades.get(&idx) {
                    children_indices.retain(|child| !members.contains(child));
                }
                ComponentItem {
                    index: idx,
                    instance: instance.clone(),
                    object_id: self.object_id.clone(),
                    state_arc: state_arc.clone(),
                    selected: selected_component == Some(idx),
                    children_indices,
                }
            })
            .collect()
    }

    /// Render the component tree.
    ///
    /// `components` is supplied by the caller rather than re-read from the
    /// scene database: `get_components` deep-clones every component's JSON, and
    /// the properties panel has already paid for that once this frame.
    pub fn render<V>(
        &self,
        components: &[ComponentInstance],
        state: &LevelEditorState,
        state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
        add_button: AnyElement,
        cx: &mut Context<V>,
    ) -> impl IntoElement
    where
        V: 'static + Render,
    {
        let selected = state
            .hierarchy
            .selected_component
            .as_ref()
            .filter(|(id, _)| *id == self.object_id)
            .map(|(_, idx)| *idx);
        let items = self.build_items(components, selected, &state_arc);

        // Get root-level components (those without parents)
        let root_ids: Vec<usize> = components
            .iter()
            .enumerate()
            .filter_map(|(idx, comp)| {
                if Self::get_parent_index(comp).is_none() {
                    Some(idx)
                } else {
                    None
                }
            })
            .collect();

        let state_arc_for_root_drop = state_arc.clone();
        let state_arc_for_drop = state_arc.clone();
        // Copied: the tree asks while it renders, under the caller's lock on
        // the state, where reading it again can hang. A toggle re-renders.
        let expanded: std::collections::HashSet<usize> = state
            .hierarchy
            .expanded_components
            .iter()
            .filter(|(id, _)| *id == self.object_id)
            .map(|(_, idx)| *idx)
            .collect();
        let state_arc_for_nest = state_arc.clone();
        let state_arc_for_select = state_arc.clone();
        let notify_entity = cx.entity().downgrade();

        let config = HierarchyConfig {
            items: items.into(),
            root_ids: root_ids.into(),
            layout: HierarchyLayout::Widget,

            // Header config (for Panel layout) - not used in Widget mode
            title: None,
            header_buttons: vec![],

            // Root drop zone
            root_drop_zone: Some((
                "Root".to_string(),
                Arc::new({
                    let object_id = self.object_id.clone();
                    move |payload: ComponentDragPayload| {
                        if payload.object_id != object_id {
                            return;
                        }
                        execute_command(
                            &mut state_arc_for_root_drop.write(),
                            SceneCommand::SetComponentParent {
                                id: object_id.clone(),
                                component_index: payload.component_index,
                                parent_index: None,
                            },
                        );
                    }
                }),
            )),

            // Widget config
            widget_title: Some(t!("LevelEditor.Properties.Components").to_string()),
            widget_icon: Some(IconName::Component),
            widget_add_button: Some(add_button),
            empty_message: t!("LevelEditor.Properties.NoComponents").to_string(),

            // Drag-and-drop options
            disable_nesting: false, // Allow component nesting

            // Callbacks
            is_expanded: Arc::new(move |idx: &usize| expanded.contains(idx)),
            on_toggle_expand: Arc::new({
                let object_id = self.object_id.clone();
                let entity = notify_entity.clone();
                move |idx: &usize, _window, cx| {
                    let mut state = state_arc.write();
                    let key = (object_id.clone(), *idx);
                    if state.hierarchy.expanded_components.contains(&key) {
                        state.hierarchy.expanded_components.remove(&key);
                    } else {
                        state.hierarchy.expanded_components.insert(key);
                    }
                    drop(state);
                    if let Some(e) = entity.upgrade() {
                        cx.notify(e.entity_id());
                    }
                }
            }),
            on_select: Arc::new({
                let object_id = self.object_id.clone();
                let entity = notify_entity.clone();
                move |idx: &usize, _window, cx| {
                    state_arc_for_select.write().hierarchy.selected_component =
                        Some((object_id.clone(), *idx));
                    if let Some(e) = entity.upgrade() {
                        cx.notify(e.entity_id());
                    }
                }
            }),
            on_drop: Arc::new({
                let object_id = self.object_id.clone();
                let entity = notify_entity.clone();
                move |payload: ComponentDragPayload,
                      target_idx: &usize,
                      modifiers: &Modifiers,
                      _window,
                      cx| {
                    if payload.object_id != object_id {
                        return;
                    }

                    let from_idx = payload.component_index;
                    let to_idx = *target_idx;

                    if from_idx == to_idx {
                        return;
                    }

                    let command = if modifiers.shift {
                        SceneCommand::SetComponentParent {
                            id: object_id.clone(),
                            component_index: from_idx,
                            parent_index: None,
                        }
                    } else if modifiers.alt {
                        // Reordering shifts indices: drop the selection.
                        state_arc_for_drop.write().hierarchy.selected_component = None;
                        SceneCommand::ReorderComponent {
                            id: object_id.clone(),
                            from_index: from_idx,
                            to_index: to_idx,
                        }
                    } else {
                        SceneCommand::SetComponentParent {
                            id: object_id.clone(),
                            component_index: from_idx,
                            parent_index: Some(to_idx),
                        }
                    };
                    execute_command(&mut state_arc_for_drop.write(), command);
                    if !modifiers.shift && !modifiers.alt {
                        state_arc_for_nest
                            .write()
                            .hierarchy
                            .expanded_components
                            .insert((object_id.clone(), to_idx));
                    }

                    if let Some(e) = entity.upgrade() {
                        cx.notify(e.entity_id());
                    }
                }
            }),
        };

        HierarchicalTreeView::new(config).render(cx)
    }
}
