//! Properties dock panel.

use crate::state::LevelEditorState;
use crate::ui::{ObjectHeaderSection, ObjectTypeFieldsSection, PropertiesPanel, TransformSection};
use gpui::*;
use rust_i18n::t;
use std::sync::Arc;
use ui::{
    dock::{Panel, PanelEvent},
    input::InputState,
    v_flex, ActiveTheme,
};

/// Whether the panel stays as it is. While a game plays it shows only what the
/// user changes: a moving object changes every frame, and showing a change
/// rebuilds the card it is on and every view above the panel. It reads the
/// object again once the editor is back in edit mode.
fn held(playing: bool, user_edited: bool) -> bool {
    playing && !user_edited
}

/// Properties Panel
///
/// Like [`HierarchyPanelWrapper`], self-refreshing via its own frame pump: the
/// pump owns ALL section lifecycle work (building editors on selection change,
/// pushing refreshed values through them on scene edits) so that `render()` is
/// a pure function of already-built state. Mutating child entities mid-render
/// used to be how this panel worked — that both did the work repeatedly on
/// every spurious invalidate and re-entrantly touched other entities while
/// GPUI was mid-walk.
pub struct PropertiesPanelWrapper {
    properties: PropertiesPanel,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    focus_handle: FocusHandle,
    // New field binding system
    object_header_section: Option<Entity<ObjectHeaderSection>>,
    pub(crate) transform_section: Option<Entity<TransformSection>>,
    object_type_fields_section: Option<Entity<ObjectTypeFieldsSection>>,
    current_object_id: Option<String>,
    /// The selected object's subscription: writes made elsewhere (a gizmo
    /// drag, a script, an undo) arrive here with their new values, and the
    /// panel shows them without reading the scene.
    object_feed: Option<pulsar_world_registry::ObjectFeed>,
    /// Wakes the panel when `object_feed` queues an update.
    _object_feed_task: Option<Task<()>>,
    /// The level's `edit_count` when the feed was last read.
    seen_edits: u64,
    /// The editor was in play mode when the selection pump last looked.
    was_playing: bool,
    /// Selected object last observed by the selection pump/render pair.
    last_selected_object_id: Option<String>,
    selection_pump_started: bool,
    // DEPRECATED: Old manual property editing (will be removed)
    editing_property: Option<String>,
    property_input: Entity<InputState>,
}

/// Scene data shown by the panel (transform, header, component values) only
/// needs to refresh a few times a second. Selection changes and scrolling are
/// not affected: selection is handled immediately, and scrolling invalidates the
/// view through its own path. Gizmo drags bump the store revision at input rate,
/// which without this limit re-read and re-rendered the whole panel every frame.
impl PropertiesPanelWrapper {
    pub fn new(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let property_input = cx.new(|cx| InputState::new(window, cx));

        let mut panel = Self {
            properties: PropertiesPanel::new(),
            state,
            focus_handle: cx.focus_handle(),
            object_header_section: None,
            transform_section: None,
            object_type_fields_section: None,
            current_object_id: None,
            object_feed: None,
            _object_feed_task: None,
            seen_edits: 0,
            was_playing: false,
            last_selected_object_id: None,
            selection_pump_started: false,
            editing_property: None,
            property_input,
        };
        panel.last_selected_object_id = panel.selected_object_id();
        // Build the initial selection once. Selection changes are explicit
        // editor events; scene data reaches the panel through the selected
        // object's subscription. This panel never polls SceneDB/world
        // revisions.
        panel.sync_sections(window, cx);
        panel
    }

    fn selected_object_id(&self) -> Option<String> {
        self.state.read().scene.selected_object()
    }

    /// Poll only the cheap selection ID so a cached properties panel can
    /// notice hierarchy changes. Scene revisions are handled by the selected
    /// object's feed and must not trigger a full panel refresh here.
    fn start_selection_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_pump_started {
            return;
        }
        self.selection_pump_started = true;
        crate::ui::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, _, cx| {
            let selected = this.selected_object_id();
            // `None` is a meaningful selection state too: deselecting wakes
            // the panel once so `sync_sections` can remove stale content.
            if selected != this.last_selected_object_id {
                this.last_selected_object_id = selected;
                cx.notify();
            }
            // What the game changed was not shown: build the sections again
            // from the restored world.
            let playing = this.state.read().scene.is_play_mode();
            if std::mem::replace(&mut this.was_playing, playing) && !playing {
                this.current_object_id = None;
                cx.notify();
            }
        });
    }

    /// Bring the section entities in line with the current scene state.
    ///
    /// A revision bump means the scene data changed — not that the user
    /// selected something else. These are deliberately kept apart:
    ///
    /// Rebuilding on every revision change used to null `current_object_id`,
    /// tearing down and recreating all three sections per bump.
    /// `TransformSection` alone owns 9 `NumberBoundField`s, each with its own
    /// `Entity<InputState>`, so a dozen-odd entities were being destroyed and
    /// recreated every bump — and gizmo drags bump at input rate. It also
    /// wiped the user's expanded/collapsed property categories, which live on
    /// `ObjectTypeFieldsSection`.
    ///
    /// Same object with new data only needs the existing editors to re-read
    /// their values, which is exactly what `refresh()` does — a value push per
    /// field instead of a rebuild.
    ///
    /// Returns `true` when anything changed and the view needs invalidating.
    fn sync_sections(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let _scope = gpui::render_stats::scope("properties: sync sections");
        let _read_scope = gpui::render_stats::scope("properties: sync signature read");
        let selected_object_id = {
            let state = self.state.read();
            state.scene.selected_object()
        };
        drop(_read_scope);

        let selection_changed = selected_object_id != self.current_object_id
            || (selected_object_id.is_some() && self.object_type_fields_section.is_none());

        if !selection_changed {
            return false;
        }

        {
            let _scope = gpui::render_stats::scope("properties: rebuild selected sections");
            if let Some(ref object_id) = selected_object_id {
                let scene_db = {
                    let state = self.state.read();
                    state.scene.shared_scene()
                };
                let object_id_clone = object_id.clone();

                self.object_header_section = Some(cx.new(|cx| {
                    ObjectHeaderSection::new(
                        object_id_clone.clone(),
                        scene_db.clone(),
                        self.state.clone(),
                        window,
                        cx,
                    )
                }));
                self.transform_section = Some(cx.new(|cx| {
                    TransformSection::new(
                        object_id_clone.clone(),
                        scene_db.clone(),
                        self.state.clone(),
                        window,
                        cx,
                    )
                }));
                // Search text and collapse state follow the user from one
                // selection to the next.
                let carried = self
                    .object_type_fields_section
                    .as_ref()
                    .map(|section| section.read(cx).carry_over(cx));
                let section = cx.new(|cx| {
                    ObjectTypeFieldsSection::new(
                        object_id_clone.clone(),
                        scene_db.clone(),
                        self.state.clone(),
                        window,
                        cx,
                    )
                });
                let header_view = self.object_header_section.clone().map(AnyView::from);
                let transform_view = self.transform_section.clone().map(AnyView::from);
                section.update(cx, |section, cx| {
                    section.set_leading(header_view, transform_view);
                    if let Some(carried) = carried {
                        section.restore(carried, window, cx);
                    }
                });
                self.object_type_fields_section = Some(section);
                self.current_object_id = Some(object_id.clone());
                self.follow_object(object_id, window, cx);
            } else {
                // Clearing selection removes the old object's inspectors.
                self.end_object_feed();
                self.object_header_section = None;
                self.transform_section = None;
                self.object_type_fields_section = None;
                self.current_object_id = None;
            }
        }
        true
    }

    /// Subscribe to `object_id`, replacing the previous selection's feed.
    ///
    /// What the feed delivers is shown by pushing it straight into the
    /// sections that display it. The panel itself is not notified: a gizmo
    /// drag delivers a transform every frame, and waking the panel for each
    /// one rebuilt its tree and everything above it. Only a despawn, which
    /// changes what the panel is showing, reaches the panel.
    fn follow_object(&mut self, object_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        use engine_backend::scene::SceneWorldExt;
        self.end_object_feed();
        let (wake, woken) = smol::channel::unbounded::<()>();
        self.object_feed = {
            let state = self.state.read();
            let mut world = state.scene.world_mut();
            world.entity_for(object_id).and_then(|entity| {
                pulsar_world_registry::ObjectFeed::subscribe(&mut world, entity, move || {
                    let _ = wake.try_send(());
                })
            })
        };
        self.seen_edits = self.state.read().scene.edit_count;
        self._object_feed_task = Some(cx.spawn_in(window, async move |this, cx| {
            while woken.recv().await.is_ok() {
                while woken.try_recv().is_ok() {}
                if this
                    .update_in(cx, |this, window, cx| this.apply_object_updates(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn end_object_feed(&mut self) {
        self._object_feed_task = None;
        if let Some(feed) = self.object_feed.take() {
            let state = self.state.read();
            feed.unsubscribe(&mut state.scene.world_mut());
        }
    }

    /// Show what the selected object's subscription delivered since the
    /// last frame: the transform and header from the object itself, every
    /// component value on its card.
    fn apply_object_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use engine_backend::scene::{Name, Transform, Visibility};
        use pulsar_world_registry::ObjectUpdate;
        let Some(feed) = &self.object_feed else {
            return;
        };
        let object = feed.object();
        let held = {
            let state = self.state.read();
            let edits = state.scene.edit_count;
            let user_edited = std::mem::replace(&mut self.seen_edits, edits) != edits;
            held(state.scene.is_play_mode(), user_edited)
        };
        // Taken even when held, so a long Play does not queue without end.
        let updates = feed.take();
        if held {
            if updates
                .iter()
                .any(|update| matches!(update, ObjectUpdate::Despawned))
            {
                self.current_object_id = None;
                cx.notify();
            }
            return;
        }
        let mut header_changed = false;
        for update in updates {
            let ObjectUpdate::Changed(delta) = update else {
                // The object despawned (a full restore respawns it under the
                // same id): rebuild the sections next frame, which follows
                // whatever now carries the selection.
                self.current_object_id = None;
                cx.notify();
                return;
            };
            let header = delta.component == pulsar_scenedb::component_id::<Name>()
                || delta.component == pulsar_scenedb::component_id::<Visibility>();
            if delta.entity != object
                || !(header || delta.component == pulsar_scenedb::component_id::<Transform>())
            {
                if let Some(section) = &self.object_type_fields_section {
                    section.update(cx, |section, cx| section.apply_update(&delta, cx));
                }
                continue;
            }
            if let Some(transform) = delta
                .value
                .as_deref()
                .and_then(|v| v.downcast_ref::<Transform>())
            {
                if let Some(section) = &self.transform_section {
                    section.update(cx, |section, cx| {
                        section.show_transform(transform, window, cx)
                    });
                }
            } else if header {
                header_changed = true;
            }
        }
        if header_changed {
            if let Some(section) = &self.object_header_section {
                section.update(cx, |section, cx| section.refresh(window, cx));
            }
        }
    }

    pub fn start_editing(
        &mut self,
        property_path: String,
        current_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_property = Some(property_path);
        self.property_input.update(cx, |input, cx| {
            input.set_value(&current_value, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn commit_property_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(property_path) = self.editing_property.take() {
            let new_value = self.property_input.read(cx).text().to_string();

            // Parse and update the property
            if let Ok(value) = new_value.parse::<f64>() {
                self.update_transform_property(&property_path, value);
            }
        }
        cx.notify();
    }

    fn cancel_property_edit(&mut self, cx: &mut Context<Self>) {
        self.editing_property = None;
        cx.notify();
    }

    fn update_transform_property(&self, property_path: &str, value: f64) {
        use crate::commands::{execute_command, SceneCommand};
        let selected = self.state.read().scene.selected_object();
        if let Some(object_id) = selected {
            let obj_opt = {
                let state = self.state.read();
                let world = state.scene.world();
                crate::scene_edit::objects::get_object(&world, &object_id)
            };
            if let Some(mut obj) = obj_opt {
                match property_path {
                    "position.x" => obj.transform.position[0] = value,
                    "position.y" => obj.transform.position[1] = value,
                    "position.z" => obj.transform.position[2] = value,
                    "rotation.x" => obj.transform.rotation[0] = value as f32,
                    "rotation.y" => obj.transform.rotation[1] = value as f32,
                    "rotation.z" => obj.transform.rotation[2] = value as f32,
                    "scale.x" => obj.transform.scale[0] = value as f32,
                    "scale.y" => obj.transform.scale[1] = value as f32,
                    "scale.z" => obj.transform.scale[2] = value as f32,
                    _ => return,
                }
                let mut state = self.state.write();
                execute_command(&mut state, SceneCommand::UpdateObject { data: obj });
            }
        }
    }
}

impl Drop for PropertiesPanelWrapper {
    fn drop(&mut self) {
        self.end_object_feed();
    }
}

impl EventEmitter<PanelEvent> for PropertiesPanelWrapper {}

ui_common::panel_boilerplate!(PropertiesPanelWrapper);

impl Render for PropertiesPanelWrapper {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(window, cx);
        ui_vr::panels::exportable(crate::ui::vr::PROPERTIES, content, window, cx)
    }
}

impl PropertiesPanelWrapper {
    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // If this count tracks the window's full-draw count under
        // `WGPUI_RENDER_STATS=1`, the panel's cache is missing every frame.
        gpui::render_stats::count("properties panel: render");
        let _t = gpui::render_stats::scope("properties panel: render");

        self.start_selection_pump(window, cx);

        // Record what we are about to paint so the pump does not notify again
        // for a selection change this render has already picked up.
        self.last_selected_object_id = self.selected_object_id();

        // Selection is an explicit invalidation, unlike scene revisions. Read
        // only the selected ID here so a selection notification can replace
        // the three section entities. Data updates arrive through the selected
        // object's feed.
        self.sync_sections(window, cx);
        let _state_scope = gpui::render_stats::scope("properties: render state read");
        let state = self.state.read();
        drop(_state_scope);
        let _element_scope = gpui::render_stats::scope("properties: element build");
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(self.properties.render(
                &state,
                self.state.clone(),
                &self.editing_property,
                &self.property_input,
                &self.object_header_section,
                &self.transform_section,
                &self.object_type_fields_section,
                window,
                cx,
            ))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if this.editing_property.is_some() {
                    match event.keystroke.key.as_str() {
                        "enter" => {
                            this.commit_property_edit(cx);
                            cx.stop_propagation();
                        }
                        "escape" => {
                            this.cancel_property_edit(cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            }))
    }
}

impl Panel for PropertiesPanelWrapper {
    fn panel_name(&self) -> &'static str {
        "properties"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        t!("LevelEditor.Panels.Properties")
            .to_string()
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::held;

    #[test]
    fn a_playing_game_does_not_redraw_the_properties() {
        assert!(held(true, false));
        assert!(!held(true, true), "the user's own edits show");
        assert!(!held(false, false), "edit mode follows every change");
    }
}

#[cfg(test)]
#[path = "properties_edit_tests.rs"]
mod edit_tests;

#[cfg(test)]
#[path = "properties_perf_tests.rs"]
pub(super) mod perf_tests;

#[cfg(test)]
#[path = "inspector_stress_tests.rs"]
mod inspector_stress;

#[cfg(test)]
#[path = "property_defaults_tests.rs"]
mod property_defaults_tests;
