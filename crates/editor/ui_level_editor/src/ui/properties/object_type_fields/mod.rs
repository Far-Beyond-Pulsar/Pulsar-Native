//! Inspector section for a selected scene object.
//!
//! Each concern lives in its own sub-module:
//!
//! | Module               | Responsibility                                              |
//! |----------------------|-------------------------------------------------------------|
//! | [`conflicts`]        | Overrides that no longer fit their class.                   |
//! | [`icon_picker`]      | Object-level icon-asset picker (stored as a plain prop).   |
//! | [`property_renderer`]| Per-component property rows from the reflection registry. |
//!
//! Search, collapse, virtualization and card/category chrome come from the
//! shared [`ui_common::Inspector`].
//!
//! The legacy "Object Type" card that hard-coded `ObjectType` enum variants
//! has been removed.  Component behaviour now drives all object logic.

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SharedScene;
use gpui::{prelude::*, *};
use pulsar_reflection::{PropertyMetadata, REGISTRY};
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use ui::button::ButtonVariants as _;
use ui::confirm::ConfirmHost;
use ui::dropdown::{SearchableList, SearchableListEvent};
use ui::popover::Popover;
use ui::{v_flex, ActiveTheme, IconName, Sizable as _};
use ui_common::in_task::InTask as _;
use ui_common::inspector::{Inspector, InspectorCarry, InspectorRow};
use ui_common::{AssetPicker, PropertyStateManager};

use crate::state::LevelEditorState;

mod apply_class;
pub(crate) mod conflicts;
mod icon_picker;
mod mixed;
pub(super) mod property_renderer;

/// Cached property metadata + default instance for a single component class.
/// Populated lazily on first encounter and reused across frames to avoid the
/// per-frame `create_instance()` + `get_properties()` allocation.
pub(super) struct PropertyMetadataCacheEntry {
    pub properties: Arc<Vec<PropertyMetadata>>,
    /// Throwaway default instance, kept alive so the getter closures
    /// (which reference data inside this instance) remain valid.
    pub _default_instance: Box<dyn pulsar_reflection::EngineClass>,
}

/// Which component instance a card of the flat list stands for; a facade's
/// card (`pulsar_world_registry::Presentation::Facade`) also stands for the
/// members nested under it, whose properties follow its own.
pub(super) struct CardMeta {
    pub class_name: String,
    pub idx: usize,
    pub members: Vec<CardMember>,
}

/// A facade member's properties within its facade's card, from `start`.
pub(super) struct CardMember {
    pub class_name: String,
    pub idx: usize,
    pub start: usize,
}

impl CardMeta {
    /// The instance (class, index) property `prop_ix` of the card belongs
    /// to, and its index among that class's properties.
    pub fn resolve(&self, prop_ix: usize) -> (String, usize, usize) {
        match self.members.iter().rev().find(|m| prop_ix >= m.start) {
            Some(member) => (
                member.class_name.clone(),
                member.idx,
                prop_ix - member.start,
            ),
            None => (self.class_name.clone(), self.idx, prop_ix),
        }
    }
}

/// What each property of a card goes back to, aligned with the card's cached
/// property metadata (`None`: the property has no default).
pub(super) struct CardDefaults {
    pub values: Vec<Option<Box<dyn Any>>>,
    /// What the revert button says.
    pub tooltip: &'static str,
}

/// Items before the card items in the virtual list: the object header, the
/// transform, the icon row, the component tree and the diagnostic banner.
pub(super) const LEADING_ITEMS: usize = 5;

/// A class generation and the class an instance names.
type UnbuiltKey = (u64, pulsar_class::ClassId, String);

/// A class as it was read from the project.
type UnbuiltClass = (pulsar_class::ClassDefinition, pulsar_class::ClassVariables);

pub struct ObjectTypeFieldsSection {
    pub(super) object_id: String,
    pub(super) scene_db: SharedScene,
    /// Searchable component list for the add-component popover.
    pub(super) component_list: Entity<SearchableList<String>>,
    /// Shared level-editor state (expand/collapse, selection).
    pub(super) state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
    /// Shared property widget state (numeric inputs, colour pickers, asset pickers).
    pub(super) property_state: PropertyStateManager,
    /// Asset picker for the object-level icon prop.
    pub(super) icon_asset_picker: Option<Entity<AssetPicker>>,
    /// The section's question ("Reset all" on the class card).
    pub(crate) confirm: ConfirmHost,
    /// "Apply to class", once what its question says has been read.
    pub(super) pending_apply: Option<apply_class::PendingApply>,
    // ── Virtualized list ───────────────────────────────────────────────────
    //
    // The shared inspector owns search, collapse and the `gpui::list`; this
    // section tells it which cards exist and builds the rows it asks for.
    pub(super) inspector: Inspector<Self>,
    pub(super) card_meta: Vec<CardMeta>,
    /// The inspector's cards no longer match the component set.
    pub(super) layout_dirty: bool,
    /// What each card with a live status watches, by card key
    /// (`pulsar_world_registry::ComponentStatusRegistration`).
    pub(super) status_sources: HashMap<String, pulsar_world_registry::ComponentStatus>,
    /// Refreshes the status lines while any card has one.
    status_tick: Option<ui_common::ui_tick::UiTick>,
    /// Whether the class card existed when the layout was last built.
    pub(super) layout_had_class_view: bool,
    /// Object header and transform sections, shown as the list's first items.
    pub(super) header_view: Option<AnyView>,
    pub(super) transform_view: Option<AnyView>,
    /// Message of the diagnostic banner, when there is one.
    pub(super) diag_message: Option<&'static str>,

    // ── Performance caches ─────────────────────────────────────────────────
    /// Per-class property metadata cache.  Populated lazily on first encounter
    /// and reused across frames — avoids the per-frame `create_instance()`
    /// and `get_properties()` allocation that was the single biggest cost in the
    /// property rendering path.
    pub(super) property_metadata_cache: HashMap<String, Arc<PropertyMetadataCacheEntry>>,
    /// Number of components from the last render — used to detect structural
    /// changes without calling `get_components()` (which clones JSON).
    pub(super) cached_component_count: usize,

    // ── Live-value caches ─────────────────────
    //
    // Each mounted card reads its values once and keeps them here. After
    // that the selected object's subscription delivers every change with
    // its new value (`apply_update`); a structural change or a scene
    // rebuild rebinds and re-reads.
    /// Latest known live values per mounted component card, keyed by
    /// `(class_name, component_index)` -- the index is what keeps N
    /// instances of the same class distinct. Borrowed
    /// during row building, never consumed -- rows only read.
    pub(super) world_value_cache: HashMap<(String, usize), Rc<Vec<Box<dyn Any>>>>,
    /// Cards whose cached values are stale and must be re-pulled on the
    /// next render pass.
    pub(super) dirty_classes: HashSet<(String, usize)>,
    /// The instance entity behind each mounted live card, so a value the
    /// object's subscription delivers (`apply_update`) lands on its card.
    pub(super) card_entities: HashMap<pulsar_scenedb::Entity, (String, usize)>,
    /// Classes with no `World`-registered component id (an unresolved
    /// payload's class). Remembered so the registry lookup isn't paid every
    /// render for a card that can never have a live value.
    pub(super) unsubscribable_classes: HashSet<String>,
    /// Scene rebuild generation (`SceneDomain::rebuild_epoch`) the cards
    /// were bound in. Leaving play mode rebuilds the whole `World`, so the
    /// cards must be bound to the rebuilt world's instance entities; a
    /// mismatch rebinds.
    pub(super) subs_epoch: u64,

    // ── Class instances ──────────────────────────────────────────────
    /// The variables of the selected instance's class, read off the UI thread.
    class_variables: Option<(ClassVariablesKey, pulsar_class::ClassVariables)>,
    /// What the last read of them was asked for.
    class_variables_asked: Option<ClassVariablesKey>,
    /// The class of an instance that was never built, read off the UI thread.
    unbuilt_class: Option<(UnbuiltKey, Option<Arc<UnbuiltClass>>)>,
    /// That read while it runs.
    unbuilt_class_task: Option<Task<()>>,
    /// The read in flight: one at a time, however often the world changes.
    class_variables_task: Option<Task<()>>,
    /// The world changed while it ran, so what it brings may be old.
    class_variables_behind: bool,
    /// Class defaults of this object's components that were built from a
    /// class slot, by component index; what `card_defaults` takes for them.
    pub(super) slot_defaults: HashMap<usize, crate::scene_edit::classes::SlotDefault>,
    /// Per card, what each property goes back to.
    pub(super) card_defaults: HashMap<(String, usize), Arc<CardDefaults>>,
    /// Per card, whether each property differs from its default, found out when
    /// its row is first drawn and kept until the card's values or defaults change.
    pub(super) changed_values: HashMap<(String, usize), Vec<Option<bool>>>,
    /// Which rows differ across a selection edited as one.
    mixed: mixed::MixedValues,
    /// The fields that last drew a held value: `((class, card), property)`.
    pub(super) showing_held: std::collections::HashSet<((String, usize), usize)>,
    /// The class variables card data, when this object is a class root.
    pub(crate) class_view: Option<crate::scene_edit::classes::ClassInstanceView>,
    /// Re-read `slot_defaults` / `class_view` on the next render.
    pub(super) class_cache_dirty: bool,
    /// `classes::class_defs_generation()` the class caches were read at.
    pub(super) class_defs_generation: u64,
    /// World revision the class variables card was read at (undo/redo of a
    /// variable edit changes it without a property-change record).
    pub(super) class_view_revision: u64,
}

impl ObjectTypeFieldsSection {
    pub fn new(
        object_id: String,
        scene_db: SharedScene,
        state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // `ClassInstance` only comes from placing a class, never from here.
        let mut items: Vec<String> = REGISTRY
            .get_class_names()
            .into_iter()
            .filter(|name| *name != pulsar_class::CLASS_INSTANCE)
            .filter(|name| !pulsar_world_registry::is_internal(name))
            .map(|s| s.to_string())
            .collect();

        if let Some(pm) = plugin_manager::global() {
            let pm = pm.read();
            let plugin_defs = pm.get_all_component_definitions();
            for def in &plugin_defs {
                // A plugin's menu entry does not offer what its class keeps
                // to itself.
                if !items.contains(&def.id) && !pulsar_world_registry::is_internal(&def.id) {
                    items.push(def.id.clone());
                }
            }
        }
        items.sort();

        let component_list = cx.new(|cx| {
            SearchableList::new(window, cx, items, |name| name.clone())
                .with_empty_text("No components found")
                .with_max_width(px(240.0))
                .with_max_height(px(320.0))
                .with_icon_getter(|_| ui::IconName::Component)
        });

        let object_id_for_add = object_id.clone();
        cx.subscribe(
            &component_list,
            move |this, _, event: &SearchableListEvent<String>, cx| {
                if let SearchableListEvent::Select(class_name) = event {
                    Self::add_component(&this.state_arc, &object_id_for_add, class_name);
                    cx.notify();
                }
            },
        )
        .detach();

        // Editors that offer rows of their own wake this section when their
        // row count changes, so its list re-reads them.
        let mut property_state = PropertyStateManager::new().with_cached_rows();
        let this = cx.weak_entity();
        property_state.set_wake(Arc::new(move |cx: &mut App| {
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        let inspector = Inspector::new(
            "level-inspector",
            ui_common::inspector::SearchPlaceholder::Translated(|| {
                rust_i18n::t!("LevelEditor.Properties.Search").into_owned()
            }),
            LEADING_ITEMS,
            |this: &mut Self| &mut this.inspector,
            window,
            cx,
        );

        Self {
            object_id,
            scene_db,
            component_list,
            state_arc,
            property_state,
            icon_asset_picker: None,
            confirm: ConfirmHost::new(cx),
            pending_apply: None,
            inspector,
            card_meta: Vec::new(),
            layout_dirty: true,
            status_sources: HashMap::new(),
            status_tick: None,
            layout_had_class_view: false,
            header_view: None,
            transform_view: None,
            diag_message: None,
            property_metadata_cache: HashMap::new(),
            cached_component_count: 0,
            world_value_cache: HashMap::new(),
            dirty_classes: HashSet::new(),
            card_entities: HashMap::new(),
            unsubscribable_classes: HashSet::new(),
            subs_epoch: 0, // corrected against the live epoch on first render
            class_variables: None,
            class_variables_asked: None,
            class_variables_task: None,
            unbuilt_class: None,
            unbuilt_class_task: None,
            class_variables_behind: false,
            slot_defaults: HashMap::new(),
            card_defaults: HashMap::new(),
            changed_values: HashMap::new(),
            mixed: Default::default(),
            showing_held: Default::default(),
            class_view: None,
            class_cache_dirty: true,
            class_defs_generation: 0,
            class_view_revision: 0,
        }
    }

    /// How many fields drew a held value in place of the object's.
    #[cfg(test)]
    pub(crate) fn held_fields(&self) -> usize {
        self.showing_held.len()
    }

    /// The text the card of `class_name` shows for its string property `name`.
    #[cfg(test)]
    pub(crate) fn shown_text(&self, class_name: &str, name: &str) -> Option<String> {
        let entry = self.property_metadata_cache.get(class_name)?;
        let index = entry.properties.iter().position(|p| p.name == name)?;
        let (_, values) = self
            .world_value_cache
            .iter()
            .find(|((class, _), _)| class == class_name)?;
        values.get(index)?.downcast_ref::<String>().cloned()
    }

    /// Invalidate ALL per-card state -- next render rebinds and re-pulls
    /// everything. For undo/redo's wholesale `World` rebuild and structural
    /// card-set changes.
    fn reset_world_subscription_state(&mut self) {
        self.layout_dirty = true;
        self.card_entities.clear();
        self.world_value_cache.clear();
        self.dirty_classes.clear();
        self.unsubscribable_classes.clear();
        self.subs_epoch = self.state_arc.read().scene.rebuild_epoch;
        self.class_cache_dirty = true;
    }

    /// The defaults may be others now: read them, and what differs, again.
    fn forget_defaults(&mut self) {
        self.card_defaults.clear();
        self.changed_values.clear();
    }

    /// Re-read the class caches (slot defaults, class variables card) when
    /// something that feeds them changed.
    ///
    /// Both come from the definition the instance was built from, which the
    /// world holds: selecting or editing an instance reads no file on the UI
    /// thread. The class's script variables are in its compiled module, so
    /// they are read in a task and the card shows once they arrive.
    fn refresh_class_caches(&mut self, cx: &mut Context<Self>) {
        let generation = crate::scene_edit::classes::class_defs_generation();
        let revision = self.state_arc.read().scene.world_revision();
        if self.class_view.is_some() && revision != self.class_view_revision {
            self.class_view_revision = revision;
            self.refresh_class_view(generation, revision, cx);
        }
        if !self.class_cache_dirty && generation == self.class_defs_generation {
            return;
        }

        // Most inspected objects are ordinary scene entities. Only placed
        // class roots and their generated children can have class defaults
        // or a class variables card.
        if self.class_view.is_none() && self.slot_defaults.is_empty() {
            let belongs_to_class = {
                let world = self.scene_db.read_traced();
                crate::scene_edit::classes::class_root_of(&world.world, &self.object_id).is_some()
            };
            if !belongs_to_class {
                self.forget_defaults();
                self.class_cache_dirty = false;
                self.class_defs_generation = generation;
                self.class_view_revision = revision;
                return;
            }
        }
        self.class_view_revision = revision;
        self.class_cache_dirty = false;
        self.class_defs_generation = generation;
        self.forget_defaults();
        let built = {
            let world = self.scene_db.read_traced();
            crate::scene_edit::classes::built_slot_defaults(&world.world, &self.object_id)
        };
        self.slot_defaults = match built {
            Some(built) => built,
            // An instance that was never built: its class may be in the
            // project all the same.
            None => {
                let class = self.unbuilt_class(generation, cx).flatten();
                let world = self.scene_db.read_traced();
                class.map_or_else(Default::default, |class| {
                    crate::scene_edit::classes::slot_defaults_of(
                        &world.world,
                        &self.object_id,
                        &class.0,
                    )
                })
            }
        };
        self.refresh_class_view(generation, revision, cx);
    }

    /// Rebuild the class variables card, and ask for the class's variables
    /// when the ones held are not of this class, its generation and this world.
    fn refresh_class_view(&mut self, generation: u64, revision: u64, cx: &mut Context<Self>) {
        use crate::scene_edit::classes;
        let (definition, unbuilt) = {
            let world = self.scene_db.read_traced();
            let definition = classes::built_definition_of(&world.world, &self.object_id).cloned();
            let unbuilt = definition.is_none()
                && classes::class_instance(&world.world, &self.object_id).is_some();
            (definition, unbuilt)
        };
        let Some(definition) = definition else {
            if !unbuilt {
                self.class_view = None;
                return;
            }
            // While it is read, what the card shows stays.
            if let Some(class) = self.unbuilt_class(generation, cx) {
                let world = self.scene_db.read_traced();
                let found = class.as_deref().map(|(def, variables)| (def, variables));
                self.class_view =
                    classes::class_instance_view_of(&world.world, &self.object_id, found);
            }
            return;
        };
        let key = ClassVariablesKey {
            class: definition.id.clone(),
            generation,
            revision,
        };
        match &self.class_variables {
            Some((held, variables)) if held.is_of(&key) => {
                let world = self.scene_db.read_traced();
                self.class_view =
                    classes::built_instance_view(&world.world, &self.object_id, variables);
            }
            // The card of another class is not shown meanwhile. The same
            // class's stays until the new variables arrive.
            _ => {
                let same_class = self
                    .class_view
                    .as_ref()
                    .is_some_and(|view| view.class_id == definition.id.to_string());
                if !same_class {
                    self.class_view = None;
                }
            }
        }
        self.ask_class_variables(key, definition, cx);
    }

    /// The class of the inspected instance, which was never built. `None`:
    /// it is being read, and the caches are rebuilt when it has arrived.
    /// `Some(None)`: the project has no such class.
    ///
    /// Finding a class scans the project, so it runs in a task, once for each
    /// class and generation: this is asked on every change of the world.
    fn unbuilt_class(
        &mut self,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Option<Option<Arc<UnbuiltClass>>> {
        use crate::scene_edit::classes;
        let instance = {
            let world = self.scene_db.read_traced();
            let root = classes::class_root_of(&world.world, &self.object_id);
            root.and_then(|root| pulsar_class::world::class_instance_of(&world.world, root))
        };
        let Some(instance) = instance else {
            return Some(None);
        };
        let key = (
            generation,
            instance.class.clone(),
            instance.class_name.clone(),
        );
        if let Some((held, class)) = &self.unbuilt_class {
            if *held == key {
                return Some(class.clone());
            }
        }
        if self.unbuilt_class_task.is_none() {
            self.unbuilt_class_task = Some(cx.in_task(
                TaskDescription::new("Find an object's class", "classes", TaskDuration::Short),
                move |_| {
                    let definition = classes::project_registry().definition_for(&instance);
                    definition.map(|def| {
                        let variables = def.class_variables();
                        Arc::new((def, variables))
                    })
                },
                move |this: &mut Self, class, cx| {
                    this.unbuilt_class_task = None;
                    this.unbuilt_class = Some((key, class));
                    this.class_cache_dirty = true;
                    cx.notify();
                },
            ));
        }
        None
    }

    fn ask_class_variables(
        &mut self,
        key: ClassVariablesKey,
        definition: pulsar_class::ClassDefinition,
        cx: &mut Context<Self>,
    ) {
        if self.class_variables_asked.as_ref() == Some(&key) {
            return;
        }
        if self.class_variables_task.is_some() {
            self.class_variables_behind = true;
            return;
        }
        self.class_variables_asked = Some(key.clone());
        self.class_variables_task = Some(cx.in_task(
            TaskDescription::new("Read a class's variables", "classes", TaskDuration::Short),
            move |_| definition.class_variables(),
            move |this: &mut Self, variables, cx| {
                this.class_variables_task = None;
                let changed = this
                    .class_variables
                    .as_ref()
                    .is_none_or(|(held, old)| !held.is_of(&key) || *old != variables);
                this.class_variables = Some((key, variables));
                let behind = std::mem::take(&mut this.class_variables_behind);
                if changed {
                    this.class_cache_dirty = true;
                    cx.notify();
                } else if behind {
                    // Read again, without recomputing the slot and card
                    // defaults: a playing game changes the world during
                    // every read.
                    this.class_view_revision = this.class_view_revision.wrapping_sub(1);
                    cx.notify();
                }
            },
        ));
    }

    /// Add Component: the class default, attached through the command
    /// layer so it is one undo step. A class this build cannot attach to a
    /// scene object (a plugin-only class) is refused there.
    fn add_component(
        state_arc: &Arc<parking_lot::RwLock<LevelEditorState>>,
        object_id: &str,
        class_name: &str,
    ) {
        let result = crate::commands::execute_command(
            &mut state_arc.write(),
            crate::commands::SceneCommand::AddComponent {
                id: object_id.to_string(),
                class_name: class_name.to_string(),
                value: None,
            },
        );
        if !result.changed {
            tracing::warn!(
                "Could not add {class_name} to '{object_id}': {}",
                result.no_op_reason
            );
        }
    }

    fn diag_card_element(&self, message: &str, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .w_full()
            .gap_1()
            .p_3()
            .bg(cx.theme().sidebar)
            .rounded(px(8.0))
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child(message.to_string()),
            )
            .into_any_element()
    }
}

/// What a read of a class's variables was for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ClassVariablesKey {
    class: pulsar_class::ClassId,
    /// `classes::class_defs_generation()`.
    generation: u64,
    /// The world's revision.
    revision: u64,
}

impl ClassVariablesKey {
    /// Whether variables read for `self` are the ones of `other`'s class as it
    /// is now. The world's revision is not the class's.
    fn is_of(&self, other: &Self) -> bool {
        self.class == other.class && self.generation == other.generation
    }
}

/// How often the status lines of the shown cards are read again.
const STATUS_REFRESH: std::time::Duration = std::time::Duration::from_millis(250);

/// Whether two snapshots of a card's displayed values are equal, compared
/// by their reflected JSON (a value that cannot be serialized counts as
/// changed).
fn displayed_values_equal(a: &[Box<dyn Any>], b: &[Box<dyn Any>]) -> bool {
    let registry = &pulsar_reflection::RUNTIME_TYPE_REGISTRY;
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            match (
                registry.serialize_json_for_any(a.as_ref()),
                registry.serialize_json_for_any(b.as_ref()),
            ) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            }
        })
}

impl ObjectTypeFieldsSection {
    /// Replace what card `card_key` watches; whether its line changed.
    pub(super) fn set_status_source(
        &mut self,
        card_key: &str,
        source: Option<pulsar_world_registry::ComponentStatus>,
    ) -> bool {
        let line = source.as_ref().and_then(|source| source());
        match source {
            Some(source) => {
                self.status_sources.insert(card_key.to_string(), source);
            }
            None => {
                self.status_sources.remove(card_key);
            }
        }
        self.inspector.set_card_status(card_key, line)
    }

    /// Reads every watched status again; whether any line changed.
    fn refresh_statuses(&mut self) -> bool {
        let mut changed = false;
        for (key, source) in &self.status_sources {
            changed |= self.inspector.set_card_status(key, source());
        }
        changed
    }

    /// Apply one change the object's subscription delivered. A live card's
    /// new value replaces its cached values directly; a change to the card
    /// set (an instance added, removed, reordered or toggled) or to an
    /// unresolved payload rebinds; a class-variable change re-reads the
    /// class caches.
    pub fn apply_update(
        &mut self,
        delta: &pulsar_world_registry::ObjectDelta,
        cx: &mut Context<Self>,
    ) {
        use engine_backend::scene::attachments::{
            ComponentAttachments, ComponentMeta, ComponentOwner, UnresolvedComponent,
        };
        use pulsar_scenedb::{component_id, ComponentChangeKind};
        if delta.component == component_id::<pulsar_class::ClassInstance>() {
            self.class_cache_dirty = true;
            cx.notify();
            return;
        }
        let structural = [
            component_id::<ComponentMeta>(),
            component_id::<ComponentOwner>(),
            component_id::<ComponentAttachments>(),
            component_id::<UnresolvedComponent>(),
        ]
        .contains(&delta.component);
        match self.card_entities.get(&delta.entity).cloned() {
            Some(card) if !structural && delta.kind != ComponentChangeKind::Removed => {
                let Some(value) = delta.value.as_deref() else {
                    self.dirty_classes.insert(card);
                    cx.notify();
                    return;
                };
                let Some(entry) = self.property_metadata_cache.get(&card.0).cloned() else {
                    return;
                };
                let Some(class) = pulsar_world_registry::value_engine_class(&card.0, value) else {
                    return;
                };
                let warning = property_renderer::warning_about(&card.0, class);
                let warning = property_renderer::with_link_problems(
                    warning,
                    &self.scene_db.read_traced().world,
                    &self.object_id,
                    &card.0,
                    card.1,
                );
                let note = property_renderer::card_note(&card.0, warning);
                let key = format!("{}#{}", card.0, card.1);
                if self.inspector.set_card_note(&key, note) {
                    cx.notify();
                }
                if let Some(watch) = pulsar_world_registry::component_status_watch(&card.0) {
                    let key = format!("{}#{}", card.0, card.1);
                    if self.set_status_source(&key, watch(class.as_any())) {
                        cx.notify();
                    }
                }
                let values: Vec<Box<dyn Any>> = entry
                    .properties
                    .iter()
                    .map(|prop| (prop.getter)(class))
                    .collect();
                // A change to fields the card does not show (a terrain's
                // edit journal on every sculpt stamp) repaints nothing: the
                // section rebuild it would cost lays out every card.
                let unchanged = self
                    .world_value_cache
                    .get(&card)
                    .is_some_and(|shown| displayed_values_equal(shown, &values));
                self.changed_values.remove(&card);
                self.world_value_cache.insert(card.clone(), Rc::new(values));
                self.dirty_classes.remove(&card);
                if !unchanged {
                    cx.notify();
                }
            }
            Some(_) => {
                self.property_metadata_cache.clear();
                self.reset_world_subscription_state();
                cx.notify();
            }
            None if structural => {
                self.property_metadata_cache.clear();
                self.reset_world_subscription_state();
                cx.notify();
            }
            None => {}
        }
    }
}

impl Render for ObjectTypeFieldsSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // ── Detect structural changes without full get_components() ────────
        let current_count = {
            let world = self.scene_db.read_traced();
            crate::scene_edit::components::component_count(&world.world, &self.object_id)
        };
        let count_changed = current_count != self.cached_component_count;
        self.cached_component_count = current_count;

        // Clear cached values for structurally-changed objects so stale
        // entries from removed/renamed components don't persist.
        if count_changed {
            self.property_metadata_cache.clear();
            // The card set itself changed: every binding/cache entry is
            // suspect (a removed card's binding must go; a re-added one must
            // be bound to its possibly-new entity).
            self.reset_world_subscription_state();
        }

        // Undo/redo rebuilt the whole `World`: rebind every card to the
        // rebuilt world's instance entities -- see
        // `SceneDomain::rebuild_epoch`.
        if self.subs_epoch != self.state_arc.read().scene.rebuild_epoch {
            self.reset_world_subscription_state();
        }

        // Class variables feed the class card and the slot override markers.
        self.refresh_class_caches(cx);
        let has_class_view = self.class_view.is_some();
        if has_class_view != self.layout_had_class_view {
            self.layout_had_class_view = has_class_view;
            self.layout_dirty = true;
        }

        // Metadata only: names/order/enabled/parents. Read when the list shape
        // must be rebuilt; the component tree item re-reads it for itself.
        if self.layout_dirty {
            let attached = {
                let world = self.scene_db.read_traced();
                crate::scene_edit::components::get_components_metadata(
                    &world.world,
                    &self.object_id,
                )
            };
            self.diag_message = if attached.is_empty() {
                Some("⚠ No components attached")
            } else if attached
                .iter()
                .all(|c| !REGISTRY.has_class(c.class_name.as_str()))
            {
                Some("⚠ Components not found in registry")
            } else {
                None
            };
            self.rebuild_layout(&attached);
        }

        // Editors that offer rows of their own (long arrays) changed their
        // count when opened or edited: their rows join the list.
        for (key, prop, count) in self.property_state.virtual_row_counts(cx) {
            self.inspector.set_extra_rows(&key, &prop, count);
        }

        // Status lines change without the component changing: polled, only
        // while a card shows one.
        if self.status_sources.is_empty() {
            self.status_tick = None;
        } else if self.status_tick.is_none() {
            self.status_tick = Some(ui_common::ui_tick::every(
                STATUS_REFRESH,
                cx,
                |this: &mut Self, cx| {
                    if this.refresh_statuses() {
                        cx.notify();
                    }
                },
            ));
        }

        let rows = self.inspector.render(Self::render_row, cx);
        self.confirm.wrap(rows)
    }
}

impl ObjectTypeFieldsSection {
    /// A row the shared inspector asks this section to build: the leading
    /// rows (object header ... diagnostics), a property, or the class card.
    fn render_row(
        &mut self,
        row: InspectorRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use super::{ComponentHierarchyPanel, PropertiesPanel};

        let _scope = gpui::render_stats::scope(match row {
            InspectorRow::Leading(0) => "properties row: object header",
            InspectorRow::Leading(1) => "properties row: transform",
            InspectorRow::Leading(2) => "properties row: icon",
            InspectorRow::Leading(3) => "properties row: component tree",
            InspectorRow::Leading(_) => "properties row: leading (other)",
            InspectorRow::Property { .. } => "properties row: property",
            InspectorRow::Child { .. } => "properties row: child",
            InspectorRow::Body { .. } => "properties row: class card",
        });
        let wrap = |el: AnyElement| div().w_full().pt_3().child(el).into_any_element();
        match row {
            InspectorRow::Leading(0) => match &self.header_view {
                Some(view) => PropertiesPanel::cached_section_view(view),
                None => div().into_any_element(),
            },
            InspectorRow::Leading(1) => match &self.transform_view {
                Some(view) => wrap(PropertiesPanel::isolated_section_view(view)),
                None => div().into_any_element(),
            },
            InspectorRow::Leading(2) => wrap(self.render_icon_row(window, cx)),
            InspectorRow::Leading(3) => {
                let list = self.component_list.clone();
                let add_popover = Popover::<SearchableList<String>>::new("add-component-picker")
                    .anchor(Corner::TopRight)
                    .trigger(
                        ui::button::Button::new("add-component-btn")
                            .icon(IconName::Plus)
                            .tooltip(
                                rust_i18n::t!("LevelEditor.Properties.AddComponent").into_owned(),
                            )
                            .xsmall()
                            .ghost(),
                    )
                    .content(move |_window, _cx| list.clone())
                    .into_any_element();
                let attached = {
                    let world = self.scene_db.read_traced();
                    crate::scene_edit::components::get_components_metadata(
                        &world.world,
                        &self.object_id,
                    )
                };
                let state = self.state_arc.read();
                let tree = ComponentHierarchyPanel::new(self.object_id.clone())
                    .render(&attached, &state, self.state_arc.clone(), add_popover, cx)
                    .into_any_element();
                drop(state);
                wrap(tree)
            }
            InspectorRow::Leading(4) => match self.diag_message {
                Some(message) => wrap(self.diag_card_element(message, cx)),
                None => div().into_any_element(),
            },
            InspectorRow::Leading(_) => div().into_any_element(),
            InspectorRow::Property { card, prop } => {
                let row = self.render_property_item(card, prop, window, cx);
                self.inspector.wrap_row(card, prop, row, cx)
            }
            InspectorRow::Child { card, prop, ix } => {
                // A row of a long value (an array) the property's editor offers.
                let Some((key, name)) = self
                    .inspector
                    .card(card)
                    .and_then(|c| Some((c.key.clone(), c.props.get(prop)?.name.clone())))
                else {
                    return div().into_any_element();
                };
                let Some(rows) = self.property_state.virtual_rows(&key, &name) else {
                    return div().into_any_element();
                };
                let el = rows.render_row(ix, window, cx);
                self.inspector.wrap_row(card, prop, el, cx)
            }
            InspectorRow::Body { .. } => self
                .render_class_card(window, cx)
                .unwrap_or_else(|| div().into_any_element()),
        }
    }

    /// Search text and collapse state to carry to the section built for the
    /// next selection, so they survive clicking around the hierarchy.
    pub fn carry_over(&self, cx: &App) -> InspectorCarry {
        self.inspector.carry_over(cx)
    }

    /// Restore what [`Self::carry_over`] saved.
    pub fn restore(
        &mut self,
        carried: InspectorCarry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspector.restore(carried, window, cx);
    }

    /// The sections shown above the component cards, inside the same scroll.
    pub fn set_leading(&mut self, header: Option<AnyView>, transform: Option<AnyView>) {
        self.header_view = header;
        self.transform_view = transform;
    }
}

#[cfg(test)]
impl ObjectTypeFieldsSection {
    /// Test hook: scroll the virtual list.
    pub fn scroll_by(&self, distance: Pixels) {
        self.inspector.scroll_by(distance);
    }

    /// Test hook: open every card.
    pub fn expand_all(&mut self) {
        self.inspector.expand_all();
    }
}
