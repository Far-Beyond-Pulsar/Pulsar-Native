//! Shared reflected properties panel system
//!
//! This module provides a centralized system for rendering reflected component
//! properties that is used by the level editor, the blueprint prefab editor,
//! the shader/blueprint node inspectors and the asset import configurator.
//!
//! # Division of responsibility
//!
//! This layer knows about exactly three things: a property's
//! [`RuntimeTypeInfo`], its current value as `&dyn Any`, and a write-back
//! callback.  It has **no** knowledge of widgets — not their types, not their
//! events, not their lifecycle.  Each editor is a self-contained GPUI entity
//! that creates its own child entities, registers its own subscriptions and
//! calls `write_back` itself.  Adding a new property type means registering an
//! editor with `#[pulsar_type(editor = ...)]`; nothing in this file changes.

use gpui::{prelude::*, *};
use pulsar_reflection::{BoundPropertyEditor, RuntimeTypeInfo};
use serde_json::Value;
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

// ============================================================================
// Type Aliases and Traits
// ============================================================================

/// Callback for reading a property value from the data source
pub type PropertyReader = Arc<dyn Fn(&str, &str) -> Value + Send + Sync>;

/// Callback for writing a property value to the data source
pub type PropertyWriter = Arc<dyn Fn(&str, &str, Value) + Send + Sync>;

/// Configuration for the reflected properties panel
pub struct ReflectedPropertiesPanelConfig {
    /// ID prefix for UI elements (e.g., "level", "prefab")
    pub id_prefix: String,
    /// Whether to show the component hierarchy list
    pub show_component_list: bool,
    /// Optional component list renderer
    pub component_list_renderer: Option<Box<dyn Fn(&mut App) -> AnyElement>>,
}

impl Default for ReflectedPropertiesPanelConfig {
    fn default() -> Self {
        Self {
            id_prefix: "panel".to_string(),
            show_component_list: false,
            component_list_renderer: None,
        }
    }
}

// ============================================================================
// Color Utilities
// ============================================================================

pub fn rgba_to_hsla(rgba: [f32; 4]) -> Hsla {
    pulsar_reflection::prims::core::color::rgba_to_hsla(rgba)
}

pub fn hsla_to_rgba(hsla: Hsla) -> [f32; 4] {
    pulsar_reflection::prims::core::color::hsla_to_rgba(hsla)
}

// ============================================================================
// Property State Management
// ============================================================================

/// Cache of live property-editor instances, keyed by `(class_name, prop_name)`.
///
/// Panels own one of these and hand it to [`render_property_row_runtime`].  An
/// editor is constructed the first time its property is rendered and reused
/// afterwards, so it keeps focus, caret position and popover state across
/// re-renders.
///
/// Entries are opaque: [`BoundPropertyEditor`] is a renderable handle plus a
/// type-erased value setter, so this cache never learns what kind of widget it
/// is holding.
pub struct PropertyStateManager {
    editors: HashMap<(String, String), BoundPropertyEditor>,
    /// Staleness flags of composite (array / struct) editors, which cannot
    /// afford to re-read their value every frame; see
    /// [`PropertyStateManager::mark_stale`].
    stale: HashMap<(String, String), std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The host's wake-up, given to editors that offer rows.
    wake: Option<Arc<dyn Fn(&mut App) + Send + Sync>>,
    /// Wrap every row in an auto-height cached view boundary, so a hover,
    /// caret blink or edit inside one row rebuilds that row instead of the
    /// whole panel. See [`PropertyStateManager::with_cached_rows`].
    cached_rows: bool,
}

impl PropertyStateManager {
    pub fn new() -> Self {
        Self {
            editors: HashMap::new(),
            stale: HashMap::new(),
            wake: None,
            cached_rows: false,
        }
    }

    /// Make every row this manager renders its own cached view
    /// ([`AnyView::cached_auto_height`]).
    ///
    /// Without it a row is just a child view: any notify inside any row (a
    /// pointer entering a button, the caret blinking, a value being pushed in)
    /// re-renders, re-lays-out and re-prepaints every row of the panel, since
    /// the nearest cached ancestor is the panel itself. With it, only the row
    /// that changed rebuilds.
    ///
    /// Opt-in because a cached row is laid out as `w_full()` with its remembered
    /// content height: right for rows that fill the panel width (every built-in
    /// editor), wrong for a custom editor with an intrinsic width.
    pub fn with_cached_rows(mut self) -> Self {
        self.cached_rows = true;
        self
    }

    /// Drop every cached editor.
    ///
    /// Call this when the panel switches to a different object so stale editor
    /// state cannot leak across selections.
    pub fn clear(&mut self) {
        self.editors.clear();
        self.stale.clear();
    }

    /// Register the host's wake-up for editors that offer rows of their own
    /// (`pulsar_reflection::VirtualRows`): they call it when their row count
    /// or content changes, so the host re-reads [`Self::virtual_row_counts`].
    pub fn set_wake(&mut self, wake: Arc<dyn Fn(&mut App) + Send + Sync>) {
        for editor in self.editors.values() {
            if let Some(rows) = &editor.rows {
                rows.on_change(wake.clone());
            }
        }
        self.wake = Some(wake);
    }

    /// Rows offered by the property's editor, if it offers any.
    pub fn virtual_rows(
        &self,
        editor_key: &str,
        prop_name: &str,
    ) -> Option<Arc<dyn pulsar_reflection::VirtualRows>> {
        self.editors
            .get(&(editor_key.to_string(), prop_name.to_string()))
            .and_then(|e| e.rows.clone())
    }

    /// `(editor_key, prop_name, rows)` for every built editor that offers rows.
    pub fn virtual_row_counts(&self, cx: &App) -> Vec<(String, String, usize)> {
        self.editors
            .iter()
            .filter_map(|((key, prop), editor)| {
                let rows = editor.rows.as_ref()?;
                Some((key.clone(), prop.clone(), rows.row_count(cx)))
            })
            .collect()
    }

    /// The live editor view for a property, if one has been built.
    pub fn editor_view(&self, editor_key: &str, prop_name: &str) -> Option<AnyView> {
        self.editors
            .get(&(editor_key.to_string(), prop_name.to_string()))
            .map(|e| e.view.clone())
    }

    /// Tell composite (array / struct) editors owned by `editor_key` that
    /// their value changed outside the editor.  Call it when the data source
    /// refreshes the value; without it such an editor re-reads only when the
    /// address of the value it is handed changes.
    pub fn mark_stale(&self, editor_key: &str) {
        for ((key, _), flag) in &self.stale {
            if key == editor_key {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        for ((key, _), editor) in &self.editors {
            if key == editor_key {
                if let Some(rows) = &editor.rows {
                    rows.mark_stale();
                }
            }
        }
    }
}

impl Default for PropertyStateManager {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Runtime-Type-Aware Property Rendering
// ============================================================================

/// Render one property row.
///
/// Looks up the editor registered for `type_info`, constructing it on first use
/// and reusing the cached instance afterwards, then pushes the current value
/// into it before rendering.  Returns a placeholder when the property's type
/// has no registered editor.
///
/// `editor_key` identifies the OWNING CARD in the editor cache — it must be
/// unique per component INSTANCE, not just per class: an object with two
/// instances of the same component class must get two independent editors,
/// or both cards would share widget state and every
/// keystroke would land in whichever card rendered first. Callers typically
/// pass something like `"{class_name}#{component_index}"`. `class_name`
/// itself still flows to the editor factory untouched (labels, naming).
#[expect(clippy::too_many_arguments)]
pub fn render_property_row_runtime<V: 'static>(
    state: &mut PropertyStateManager,
    id_prefix: &str,
    editor_key: &str,
    class_name: &str,
    display_name: &str,
    prop_name: &str,
    type_info: &'static RuntimeTypeInfo,
    current_value: &dyn Any,
    write_back: Arc<dyn Fn(Box<dyn Any + Send>, &mut Window, &mut App) + Send + Sync>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement {
    render_limited_property_row(
        state,
        id_prefix,
        editor_key,
        class_name,
        display_name,
        prop_name,
        type_info,
        pulsar_reflection::PropertyLimits::NONE,
        current_value,
        write_back,
        window,
        cx,
    )
}

/// [`render_property_row_runtime`] for a property that takes numbers within
/// `limits` only (`PropertyMetadata::limits`).
#[expect(clippy::too_many_arguments)]
pub fn render_limited_property_row<V: 'static>(
    state: &mut PropertyStateManager,
    id_prefix: &str,
    editor_key: &str,
    class_name: &str,
    display_name: &str,
    prop_name: &str,
    type_info: &'static RuntimeTypeInfo,
    limits: pulsar_reflection::PropertyLimits,
    current_value: &dyn Any,
    write_back: Arc<dyn Fn(Box<dyn Any + Send>, &mut Window, &mut App) + Send + Sync>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement {
    use crate::property_editor_registry::{PropertyEditorArgs, PROPERTY_EDITOR_REGISTRY};

    let factory = PROPERTY_EDITOR_REGISTRY.get(type_info.type_id);
    // A container with no editor of its own gets the composite editor.
    if factory.is_none() && !crate::composite_editor::is_composite(type_info) {
        return div().text_sm().child("(nyi)").into_any_element();
    }

    let key = (editor_key.to_string(), prop_name.to_string());
    let editor = match state.editors.get(&key) {
        Some(editor) => editor.clone(),
        None => {
            let args = PropertyEditorArgs {
                id_prefix,
                class_name,
                display_name,
                prop_name,
                type_info,
                current_value,
                limits,
                write_back,
            };
            let editor = match factory {
                Some(factory) => factory(&args, window, cx),
                None => {
                    let (editor, stale) = crate::composite_editor::build(&args, window, cx);
                    state.stale.insert(key.clone(), stale);
                    editor
                }
            };
            if let (Some(rows), Some(wake)) = (&editor.rows, &state.wake) {
                rows.on_change(wake.clone());
                // An editor that starts open has rows before anything changed,
                // and this render has already counted them: count again.
                if rows.row_count(cx) > 0 {
                    let wake = wake.clone();
                    cx.defer(move |cx| wake(cx));
                }
            }
            state.editors.insert(key, editor.clone());
            editor
        }
    };

    // Push the latest value in so edits made elsewhere (undo, a viewport drag,
    // another panel) reach the editor. Editors no-op when it is unchanged.
    (editor.set_value)(current_value, window, cx);

    if state.cached_rows {
        editor
            .view
            .cached_auto_height(StyleRefinement::default().w_full().flex_shrink_0())
            .into_any_element()
    } else {
        editor.view.into_any_element()
    }
}

// ============================================================================
// Values that differ from their default
// ============================================================================

/// Whether one property row's value differs from its default (the class's, for
/// an object built from a class; otherwise what the component declares, see
/// `pulsar_reflection::PropertyDefaults`), and how to put the default back.
///
/// `on_revert` should go through the panel's normal write path (the same
/// `write_back` the row's editor uses) with the default value, so a revert
/// is an ordinary, undoable property edit.
#[derive(Clone)]
pub struct PropertyOverride {
    pub overridden: bool,
    /// What the revert button says it does.
    pub tooltip: &'static str,
    pub on_revert: Option<Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>>,
}

/// The room a row keeps for its revert button.
const REVERT_WIDTH: f32 = 20.0;

/// Wrap a row from [`render_property_row_runtime`] with its override
/// state: an accent bar marks an overridden value, and a revert button
/// restores the default. Rows that are not overridden keep the room of both,
/// so columns line up and nothing moves when a value starts to differ.
pub fn decorate_property_override<V: 'static>(
    row: AnyElement,
    id: impl Into<ElementId>,
    state: &PropertyOverride,
    cx: &mut Context<V>,
) -> AnyElement {
    use ui::button::{Button, ButtonVariants as _};
    use ui::{h_flex, ActiveTheme, IconName, Sizable};

    let marker = div()
        .w(px(2.0))
        .h_full()
        .min_h(px(18.0))
        .rounded(px(1.0))
        .when(state.overridden, |d| d.bg(cx.theme().primary));
    let revert = state.on_revert.clone().filter(|_| state.overridden);
    h_flex()
        .w_full()
        .items_center()
        .gap_1()
        .child(marker)
        .child(div().flex_1().min_w_0().child(row))
        .child(
            div()
                .w(px(REVERT_WIDTH))
                .flex_shrink_0()
                .children(revert.map(|on_revert| {
                    Button::new(id)
                        .icon(IconName::Undo)
                        .ghost()
                        .xsmall()
                        .tooltip(state.tooltip)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            on_revert(window, cx);
                        })
                })),
        )
        .into_any_element()
}
