//! Per-component property rendering for the virtual list.
//!
//! For each [`ComponentInstance`] attached to the selected object, this module:
//!   1. Looks up cached property metadata (populated lazily, reused across frames).
//!   2. Serves current values from the section's per-card snapshot cache,
//!      re-pulling from the live World only when a signal fired for that
//!      specific card since the last render: its own
//!      World subscription event, a legacy JSON-path write, or a
//!      structural/epoch invalidation.
//!   3. Delegates row rendering to [`ui_common::render_property_row_runtime`],
//!      which picks the editor registered for each property's type.
//!   4. Builds the card/category/property items lazily: `rebuild_layout` describes
//!      the cards (metadata only) and `ui_common::inspector_model::flatten`
//!      applies search and collapse; `gpui::list` renders only visible items.
//!
//! Performance notes:
//! - The metadata cache eliminates the per-frame `create_instance()` +
//!   `get_properties()` allocation — previously the single biggest cost.
//! - The value snapshot cache eliminates the per-render World re-pull that
//!   used to run unconditionally for every visible property on every pass;
//!   a clean render performs zero World reads. A fresh pull holds one
//!   `store.read()` per component (`with_world_component`), reading all
//!   property values inside that lock instead of one acquisition per
//!   property.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::ComponentInstance;
use gpui::{prelude::*, *};
use pulsar_reflection::{PropertyMetadata, REGISTRY, RUNTIME_TYPE_REGISTRY};
use pulsar_scenedb::World;
use rust_i18n::t;
use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use ui::{
    button::ButtonVariants as _, confirm::Confirmation, h_flex, v_flex, ActiveTheme, Icon,
    IconName, Sizable,
};

use super::{
    CardDefaults, CardMember, CardMeta, ObjectTypeFieldsSection, PropertyMetadataCacheEntry,
};
use crate::core::commands::{execute_command, SceneCommand};
use ui_common::card_values::CardValues;
use ui_common::inspector_model::{CardDesc, PropDesc};

/// A card's values for an unresolved instance (data this build could not
/// turn into a live value), read from the instance's own payload in the
/// world: decoded whole when the class accepts it now, otherwise field by
/// field (top level, or one `#[sub_props]` group down), with the class
/// default for a field the payload lacks or cannot supply.
fn read_unresolved_card_values(
    world: &World,
    object_id: &crate::scene_edit::ObjectId,
    class_name: &str,
    index: usize,
    properties: &[PropertyMetadata],
    default_instance: &dyn pulsar_reflection::EngineClass,
) -> Vec<Box<dyn Any>> {
    let payload = crate::scene_edit::components::unresolved_payload(world, object_id, index)
        .unwrap_or(serde_json::Value::Null);
    if let Some(Ok(decoded)) = REGISTRY.create_instance_from_json(class_name, &payload) {
        return properties
            .iter()
            .map(|prop| (prop.getter)(decoded.as_ref()))
            .collect();
    }
    let field = |name: &str| {
        let map = payload.as_object()?;
        map.get(name).or_else(|| {
            map.values()
                .filter_map(serde_json::Value::as_object)
                .find_map(|group| group.get(name))
        })
    };
    properties
        .iter()
        .map(|prop| {
            field(prop.name)
                .filter(|json| !json.is_null())
                .and_then(|json| {
                    RUNTIME_TYPE_REGISTRY
                        .deserialize_json_for_type(prop.type_info, json.clone())
                        .ok()
                })
                .unwrap_or_else(|| (prop.getter)(default_instance))
        })
        .collect()
}

/// Pull a live card's full value snapshot fresh from the world: one batched
/// read of the instance's typed value (the default instance's values if it
/// vanished meanwhile). This is the only place a clean render still touches
/// `World` -- every other render serves from
/// [`ObjectTypeFieldsSection::world_value_cache`].
fn read_card_values_fresh(
    world: &World,
    object_id: &crate::scene_edit::ObjectId,
    class_name: &str,
    index: usize,
    properties: &[PropertyMetadata],
    default_instance: &dyn pulsar_reflection::EngineClass,
) -> Vec<Box<dyn Any>> {
    crate::scene_edit::components::with_world_component(
        world,
        object_id,
        class_name,
        index,
        |instance| {
            properties
                .iter()
                .map(|prop| (prop.getter)(instance))
                .collect::<Vec<_>>()
        },
    )
    .unwrap_or_else(|| {
        properties
            .iter()
            .map(|prop| (prop.getter)(default_instance))
            .collect()
    })
}

/// The warning line of a `class_name` card: that the class is unfinished,
/// and what its plugin's check says about the value.
pub(super) fn card_note(class_name: &str, warning: Option<String>) -> Option<String> {
    let unfinished = pulsar_world_registry::unfinished_component(class_name)
        .map(|u| format!("Unfinished: {}. Tracked in {}.", u.reason, u.issue));
    match (unfinished, warning) {
        (Some(unfinished), Some(warning)) => Some(format!("{unfinished} {warning}")),
        (unfinished, warning) => unfinished.or(warning),
    }
}

/// What is likely wrong with a value of `class_name`: what its plugin says, and
/// the numbers that are outside their limits.
pub(super) fn warning_about(
    class_name: &str,
    value: &dyn pulsar_reflection::EngineClass,
) -> Option<String> {
    let of_plugin = pulsar_world_registry::component_warning_check(class_name)
        .and_then(|check| check(value.as_any()));
    let outside = pulsar_world_registry::property_limits::outside(class_name, value);
    let outside = outside.iter().map(|outside| format!("{outside}."));
    let all: Vec<String> = of_plugin.into_iter().chain(outside).collect();
    (!all.is_empty()).then(|| all.join(" "))
}

/// [`warning_about`] the live component instance.
fn value_warning(
    world: &World,
    object_id: &crate::scene_edit::ObjectId,
    class_name: &str,
    index: usize,
) -> Option<String> {
    let of_value = crate::scene_edit::components::with_world_component(
        world,
        object_id,
        class_name,
        index,
        |instance| warning_about(class_name, instance),
    )
    .flatten();
    with_link_problems(of_value, world, object_id, class_name, index)
}

/// `warning` with what the component refers to and does not have.
pub(super) fn with_link_problems(
    warning: Option<String>,
    world: &World,
    object_id: &str,
    class_name: &str,
    index: usize,
) -> Option<String> {
    let links = crate::scene_edit::components::link_problems(world, object_id, class_name, index);
    let all: Vec<String> = warning.into_iter().chain(links).collect();
    (!all.is_empty()).then(|| all.join(" "))
}

/// What the revert button of a value that a class gives says.
const CLASS_DEFAULT: &str = "Revert to class default";

impl ObjectTypeFieldsSection {
    /// Ensure the metadata cache is populated for `class_name`.
    fn ensure_metadata_cached(&mut self, class_name: &str) -> Option<()> {
        if self.property_metadata_cache.contains_key(class_name) {
            return Some(());
        }
        let instance = REGISTRY.create_instance(class_name)?;
        let properties = instance.get_properties();
        if properties.is_empty() {
            return None;
        }
        self.property_metadata_cache.insert(
            class_name.to_string(),
            Arc::new(PropertyMetadataCacheEntry {
                properties: Arc::new(properties),
                _default_instance: instance,
            }),
        );
        Some(())
    }

    /// Describe the cards to the shared inspector.
    ///
    /// Runs only when something that shapes the list changed (the component
    /// set, the search query, a collapse toggle): it builds metadata, never
    /// elements.  The list is told which range of items changed so the scroll
    /// position survives a collapse or a keystroke in the search box.
    pub(super) fn rebuild_layout(&mut self, attached: &[ComponentInstance]) {
        let mut cards: Vec<CardDesc> = Vec::new();
        self.card_meta.clear();
        let members = facade_members(attached);
        for (idx, component) in attached.iter().enumerate() {
            let class_name = &component.class_name;
            if members.values().flatten().any(|member| *member == idx) {
                // Shown inside its facade's card.
                continue;
            }
            if class_name == pulsar_class::CLASS_INSTANCE {
                if let Some(view) = &self.class_view {
                    cards.push(CardDesc {
                        key: format!("{class_name}#{idx}"),
                        title: format!("Class: {}", view.class_name),
                        props: Vec::new(),
                        custom: true,
                        note: None,
                    });
                    self.card_meta.push(CardMeta {
                        class_name: class_name.clone(),
                        idx,
                        members: Vec::new(),
                    });
                }
                continue;
            }
            if self.ensure_metadata_cached(class_name).is_none() {
                continue;
            }
            let Some(entry) = self.property_metadata_cache.get(class_name.as_str()) else {
                continue;
            };
            let mut props: Vec<PropDesc> = entry
                .properties
                .iter()
                .map(|p| PropDesc {
                    name: p.name.to_string(),
                    display_name: p.display_name.to_string(),
                    category: p.category.map(str::to_string),
                    category_color: p.category_color.map(str::to_string),
                    category_default_collapsed: p.category_default_collapsed,
                    category_order: p.category_order,
                    extra_rows: 0,
                })
                .collect();
            // A facade's members: their properties in its card, each member
            // a section titled by its class.
            let mut card_members = Vec::new();
            for &member in members.get(&idx).into_iter().flatten() {
                let member_class = attached[member].class_name.clone();
                if self.ensure_metadata_cached(&member_class).is_none() {
                    continue;
                }
                let Some(member_entry) = self.property_metadata_cache.get(member_class.as_str())
                else {
                    continue;
                };
                card_members.push(CardMember {
                    class_name: member_class.clone(),
                    idx: member,
                    start: props.len(),
                });
                props.extend(member_entry.properties.iter().map(|p| PropDesc {
                    name: p.name.to_string(),
                    display_name: p.display_name.to_string(),
                    category: Some(match p.category {
                        Some(category) => format!("{member_class} · {category}"),
                        None => member_class.clone(),
                    }),
                    category_color: p.category_color.map(str::to_string),
                    category_default_collapsed: true,
                    category_order: p.category_order,
                    extra_rows: 0,
                }));
            }
            cards.push(CardDesc {
                key: format!("{class_name}#{idx}"),
                title: class_name.clone(),
                props,
                custom: false,
                note: card_note(
                    class_name,
                    value_warning(
                        &self.scene_db.read_traced().world,
                        &self.object_id,
                        class_name,
                        idx,
                    ),
                ),
            });
            self.card_meta.push(CardMeta {
                class_name: class_name.clone(),
                idx,
                members: card_members,
            });
        }

        // Cards with a live status: watch what their value says to watch. Binds
        // the card to its instance, so a change reaches it while it is closed.
        let watched: Vec<(String, String, usize)> = self
            .card_meta
            .iter()
            .zip(&cards)
            .filter(|(meta, _)| {
                pulsar_world_registry::component_status_watch(&meta.class_name).is_some()
            })
            .map(|(meta, card)| (card.key.clone(), meta.class_name.clone(), meta.idx))
            .collect();
        self.inspector.set_cards(cards);
        self.layout_dirty = false;
        let gone: Vec<String> = self
            .status_sources
            .keys()
            .filter(|key| !watched.iter().any(|(card, ..)| card == *key))
            .cloned()
            .collect();
        for key in gone {
            self.set_status_source(&key, None);
        }
        for (key, class_name, idx) in watched {
            let Some(properties) = self
                .property_metadata_cache
                .get(&class_name)
                .map(|entry| Arc::clone(&entry.properties))
            else {
                continue;
            };
            self.ensure_card_values(&class_name, idx, &properties);
            let source = self.status_source_of(&class_name, idx);
            self.set_status_source(&key, source);
        }
    }

    /// What the live component instance's status watches, if it has one.
    fn status_source_of(
        &self,
        class_name: &str,
        index: usize,
    ) -> Option<pulsar_world_registry::ComponentStatus> {
        let watch = pulsar_world_registry::component_status_watch(class_name)?;
        let scene = self.scene_db.read_traced();
        crate::scene_edit::components::with_world_component(
            &scene.world,
            &self.object_id,
            class_name,
            index,
            |instance| watch(instance.as_any()),
        )
        .flatten()
    }

    /// Make sure `card_key`'s value snapshot is present and current, binding the
    /// card to its instance entity the first time it is pulled.
    fn ensure_card_values(
        &mut self,
        class_name: &str,
        idx: usize,
        properties: &[PropertyMetadata],
    ) -> Option<()> {
        let card_key = (class_name.to_string(), idx);
        let dirty = self.dirty_classes.remove(&card_key);
        if !dirty && self.world_value_cache.contains_key(&card_key) {
            return Some(());
        }
        let default_inst: &dyn pulsar_reflection::EngineClass = &*self
            .property_metadata_cache
            .get(class_name)?
            ._default_instance;
        let scene = self.scene_db.read_traced();
        let world = &scene.world;
        let object_id = &self.object_id;
        let live =
            crate::scene_edit::components::is_live_instance(world, object_id, class_name, idx);
        // Bind the card to its instance entity, so the values the object's
        // subscription delivers land on it.
        if live
            && !self.unsubscribable_classes.contains(class_name)
            && !self.card_entities.values().any(|card| card == &card_key)
        {
            if pulsar_world_registry::component_id_for_class(class_name).is_none() {
                self.unsubscribable_classes.insert(class_name.to_string());
            } else if let Some(instance) =
                crate::scene_edit::components::instance_at(world, object_id, idx)
            {
                self.card_entities.insert(instance, card_key.clone());
            }
        }
        let values = if live {
            read_card_values_fresh(world, object_id, class_name, idx, properties, default_inst)
        } else {
            read_unresolved_card_values(world, object_id, class_name, idx, properties, default_inst)
        };
        let note = card_note(class_name, value_warning(world, object_id, class_name, idx));
        drop(scene);
        self.inspector
            .set_card_note(&format!("{class_name}#{idx}"), note);
        let status = self.status_source_of(class_name, idx);
        self.set_status_source(&format!("{class_name}#{idx}"), status);
        // Array / struct editors skip re-reading unchanged values; this one
        // was just pulled fresh, so they must look again.
        self.property_state
            .mark_stale(&format!("{class_name}#{idx}"));
        self.changed_values.remove(&card_key);
        self.world_value_cache.insert(card_key, Rc::new(values));
        Some(())
    }

    /// One property row.
    ///
    /// Values come from the per-card snapshot cache and are
    /// re-pulled from `World` only when a signal fired for that card; the
    /// editor behind the row is cached per `(card, property)`, so scrolling a
    /// row out and back keeps its focus and caret state.
    pub(super) fn render_property_item(
        &mut self,
        card_ix: usize,
        prop_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty = || div().into_any_element();
        let Some(meta) = self.card_meta.get(card_ix) else {
            return empty();
        };
        // A facade's card holds its members' properties after its own.
        let (class_name, idx, prop_ix) = meta.resolve(prop_ix);
        let Some(properties) = self
            .property_metadata_cache
            .get(class_name.as_str())
            .map(|c| Arc::clone(&c.properties))
        else {
            return empty();
        };
        let Some(prop) = properties.get(prop_ix) else {
            return empty();
        };
        if self
            .ensure_card_values(&class_name, idx, &properties)
            .is_none()
        {
            return empty();
        }
        let card_key = (class_name.clone(), idx);
        // What each property goes back to, for the markers and the revert.
        let defaults = self.card_defaults_for(&class_name, idx, &properties);
        let object_id = self.object_id.clone();
        let editor_key = format!("{class_name}#{idx}");

        let write_back = {
            let state_arc = self.state_arc.clone();
            let oid = object_id.clone();
            let cls = class_name.clone();
            let pn = prop.name.to_string();
            let display_name = prop.display_name.to_string();
            Arc::new(
                move |new_val: Box<dyn Any + Send>, window: &mut Window, _cx: &mut App| {
                    let mut state = state_arc.write();
                    // A selection that shares one archetype is edited as one:
                    // component `idx` is the same kind on every object.
                    let command = match crate::ui::selection::mass_edit(&state, &oid) {
                        crate::ui::selection::MassEdit::All(peers) if state.batch_preview.on => {
                            let targets = std::iter::once(oid.clone())
                                .chain(peers)
                                .map(|id| (id, idx))
                                .collect();
                            let edit = crate::state::batch_preview::HeldEdit {
                                targets,
                                class_name: cls.clone(),
                                prop_name: pn.clone(),
                                display_name: display_name.clone(),
                                value: Arc::new(parking_lot::Mutex::new(new_val)),
                            };
                            let selection = state.scene.selected_objects();
                            state.batch_preview.hold(selection, edit);
                            window.refresh();
                            return;
                        }
                        crate::ui::selection::MassEdit::All(peers) => {
                            SceneCommand::SetComponentPropertyOnMany {
                                targets: std::iter::once(oid.clone())
                                    .chain(peers)
                                    .map(|id| (id, idx))
                                    .collect(),
                                class_name: cls.clone(),
                                prop_name: pn.clone(),
                                value: new_val,
                            }
                        }
                        _ => SceneCommand::SetComponentProperty {
                            id: oid.clone(),
                            class_name: cls.clone(),
                            component_index: idx,
                            prop_name: pn.clone(),
                            value: new_val,
                        },
                    };
                    execute_command(&mut state, command);
                },
            )
        };

        let Some(values) = self.world_value_cache.get(&card_key).map(Rc::clone) else {
            return empty();
        };
        let Some(value) = values.get(prop_ix) else {
            return empty();
        };
        let card = CardValues {
            properties: Arc::clone(&properties),
            values: Rc::clone(&values),
        };
        // A held edit shows in its field, as the value the field would have.
        let held = {
            let state = self.state_arc.read();
            let selection = state.scene.selected_objects();
            state
                .batch_preview
                .held(&selection)
                .iter()
                .find(|edit| {
                    edit.class_name == class_name
                        && edit.prop_name == prop.name
                        && edit.targets.contains(&(object_id.clone(), idx))
                })
                .map(|edit| Arc::clone(&edit.value))
        };
        let held_key = (card_key.clone(), prop_ix);
        if held.is_some() {
            self.showing_held.insert(held_key);
        } else if self.showing_held.remove(&held_key) {
            // Applied or discarded: the editor has to read the value again.
            self.property_state.mark_stale(&editor_key);
        }
        let held = held.as_ref().map(|value| value.lock());
        let shown: &dyn Any = match &held {
            Some(value) => value.as_ref(),
            None => value.as_ref(),
        };

        let row = card.show(|| {
            ui_common::render_limited_property_row(
                &mut self.property_state,
                "level",
                // Per-INSTANCE editor identity: two cards of
                // one class must never share widget state.
                &editor_key,
                &class_name,
                &prop.display_name,
                prop.name,
                prop.type_info,
                prop.limits,
                shown,
                write_back,
                window,
                cx,
            )
        });
        let waits = held.is_some();
        drop(held);

        let differs = !waits
            && self.mixed.differs(
                &self.state_arc.read(),
                &object_id,
                (&class_name, idx),
                (prop_ix, prop),
                value.as_ref(),
            );
        let row = if differs || waits {
            let (tag, color) = if waits {
                (
                    t!("LevelEditor.Properties.Held").to_string(),
                    cx.theme().warning,
                )
            } else {
                (
                    t!("LevelEditor.Properties.Mixed").to_string(),
                    cx.theme().muted_foreground,
                )
            };
            h_flex()
                .w_full()
                .items_start()
                .gap_1()
                .child(div().flex_1().min_w_0().child(row))
                .child(div().flex_shrink_0().text_xs().text_color(color).child(tag))
                .into_any_element()
        } else {
            row
        };
        let Some(default) = defaults.values.get(prop_ix).and_then(Option::as_ref) else {
            return row;
        };
        let overridden = self
            .changed_values
            .entry(card_key)
            .or_insert_with(|| vec![None; values.len()])
            .get_mut(prop_ix)
            .is_some_and(|known| {
                *known.get_or_insert_with(|| {
                    !crate::scene_edit::classes::property_equals_default(
                        value.as_ref(),
                        default.as_ref(),
                    )
                })
            });
        let revert = {
            let state_arc = self.state_arc.clone();
            let prop_name = prop.name.to_string();
            Arc::new(move |_window: &mut Window, _cx: &mut App| {
                let mut state = state_arc.write();
                // A revert is applied at once, so nothing waits for this property.
                state.batch_preview.forget(&class_name, &prop_name);
                // As an edit does: on every object of a selection that shares
                // one archetype, each to its own default.
                let targets = match crate::ui::selection::mass_edit(&state, &object_id) {
                    crate::ui::selection::MassEdit::All(peers) => {
                        std::iter::once(object_id.clone())
                            .chain(peers)
                            .map(|id| (id, idx))
                            .collect()
                    }
                    _ => vec![(object_id.clone(), idx)],
                };
                execute_command(
                    &mut state,
                    SceneCommand::RevertComponentProperty {
                        targets,
                        class_name: class_name.clone(),
                        prop_name: prop_name.clone(),
                    },
                );
            })
        };
        ui_common::decorate_property_override(
            row,
            SharedString::from(format!("revert-{editor_key}-{}", prop.name)),
            &ui_common::PropertyOverride {
                overridden,
                tooltip: defaults.tooltip,
                on_revert: Some(revert),
            },
            cx,
        )
    }
}

impl ObjectTypeFieldsSection {
    /// What each property of card `idx` goes back to: the class slot's value for
    /// a component built from one, else what the component class declares
    /// (`pulsar_reflection::PropertyDefaults`). Read once per class-cache refresh.
    fn card_defaults_for(
        &mut self,
        class_name: &str,
        idx: usize,
        properties: &[PropertyMetadata],
    ) -> Arc<CardDefaults> {
        let key = (class_name.to_string(), idx);
        if let Some(defaults) = self.card_defaults.get(&key) {
            return Arc::clone(defaults);
        }
        let defaults = Arc::new(match self.slot_defaults.get(&idx) {
            Some(slot) => CardDefaults {
                // A slot whose data does not decode has nothing to go back to.
                values: slot.instance().map_or_else(Vec::new, |instance| {
                    let getters = instance.get_properties();
                    properties
                        .iter()
                        .map(|prop| {
                            getters
                                .iter()
                                .find(|g| g.name == prop.name)
                                .map(|g| (g.getter)(instance))
                        })
                        .collect()
                }),
                tooltip: CLASS_DEFAULT,
            },
            None => CardDefaults {
                values: match self.property_metadata_cache.get(class_name) {
                    Some(entry) => properties
                        .iter()
                        .map(|prop| entry._default_instance.property_default(prop.name))
                        .collect(),
                    None => Vec::new(),
                },
                tooltip: "Reset to default",
            },
        });
        self.card_defaults.insert(key, Arc::clone(&defaults));
        defaults
    }

    /// The card of a placed class instance's `ClassInstance`: the class it
    /// references and its script variables, edited through the same
    /// reflected property rows as components. Values that differ from the
    /// class default are marked and can be reverted; both edits and reverts
    /// are undoable `SetClassVariable` commands.
    pub(super) fn render_class_card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::scene_edit::classes::ClassVariableView;
        use pulsar_class::VariableKind;

        self.show_pending_apply(window, cx);
        let view = self.class_view.clone()?;
        let object_id = self.object_id.clone();
        let mut rows: Vec<AnyElement> = Vec::new();

        if !view.resolved {
            rows.push(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(format!(
                        "Class '{}' is missing from this project; its data is kept.",
                        view.class_name
                    ))
                    .into_any_element(),
            );
        }

        rows.extend(self.render_conflicts(&view.conflicts, cx));

        for var in &view.variables {
            let ClassVariableView {
                name,
                kind,
                value,
                default,
                overridden,
            } = var;
            // The reflected type and a typed value for the row's editor.
            let typed: Option<(&'static pulsar_reflection::RuntimeTypeInfo, Box<dyn Any>)> =
                match kind {
                    VariableKind::Bool => RUNTIME_TYPE_REGISTRY.get::<bool>().map(|t| {
                        (
                            t,
                            Box::new(value.as_bool().unwrap_or(false)) as Box<dyn Any>,
                        )
                    }),
                    VariableKind::Int => RUNTIME_TYPE_REGISTRY
                        .get::<i64>()
                        .map(|t| (t, Box::new(value.as_i64().unwrap_or(0)) as Box<dyn Any>))
                        .or_else(|| {
                            RUNTIME_TYPE_REGISTRY.get::<i32>().map(|t| {
                                (
                                    t,
                                    Box::new(value.as_i64().unwrap_or(0) as i32) as Box<dyn Any>,
                                )
                            })
                        }),
                    VariableKind::Float => RUNTIME_TYPE_REGISTRY
                        .get::<f64>()
                        .map(|t| (t, Box::new(value.as_f64().unwrap_or(0.0)) as Box<dyn Any>))
                        .or_else(|| {
                            RUNTIME_TYPE_REGISTRY.get::<f32>().map(|t| {
                                (
                                    t,
                                    Box::new(value.as_f64().unwrap_or(0.0) as f32) as Box<dyn Any>,
                                )
                            })
                        }),
                    VariableKind::String => RUNTIME_TYPE_REGISTRY.get::<String>().map(|t| {
                        (
                            t,
                            Box::new(value.as_str().unwrap_or_default().to_string())
                                as Box<dyn Any>,
                        )
                    }),
                    VariableKind::Other(_) => None,
                };
            let row = match typed {
                Some((type_info, current)) => {
                    let write_back = {
                        let state_arc = self.state_arc.clone();
                        let oid = object_id.clone();
                        let var_name = name.clone();
                        Arc::new(
                            move |new_val: Box<dyn Any + Send>,
                                  _window: &mut Window,
                                  _cx: &mut App| {
                                let Ok(json) =
                                    RUNTIME_TYPE_REGISTRY.serialize_json_for_any(new_val.as_ref())
                                else {
                                    return;
                                };
                                execute_command(
                                    &mut state_arc.write(),
                                    SceneCommand::SetClassVariable {
                                        id: oid.clone(),
                                        name: var_name.clone(),
                                        value: Some(json),
                                    },
                                );
                            },
                        )
                    };
                    ui_common::render_property_row_runtime(
                        &mut self.property_state,
                        "level",
                        "ClassInstance#variables",
                        pulsar_class::CLASS_INSTANCE,
                        name,
                        name,
                        type_info,
                        current.as_ref(),
                        write_back,
                        window,
                        cx,
                    )
                }
                None => h_flex()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(name.clone()),
                    )
                    .child(div().text_sm().child(value.to_string()))
                    .into_any_element(),
            };
            let revert = {
                let state_arc = self.state_arc.clone();
                let oid = object_id.clone();
                let var_name = name.clone();
                Arc::new(move |_window: &mut Window, _cx: &mut App| {
                    execute_command(
                        &mut state_arc.write(),
                        SceneCommand::SetClassVariable {
                            id: oid.clone(),
                            name: var_name.clone(),
                            value: None,
                        },
                    );
                })
            };
            let row = ui_common::decorate_property_override(
                row,
                SharedString::from(format!("revert-class-var-{name}")),
                &ui_common::PropertyOverride {
                    overridden: *overridden,
                    tooltip: CLASS_DEFAULT,
                    on_revert: Some(revert),
                },
                cx,
            );
            let apply = (*overridden && !matches!(kind, VariableKind::Other(_)))
                .then(|| pulsar_class::ApplySelection::Variable(name.clone()));
            rows.push(self.with_apply(row, format!("apply-class-var-{name}"), apply, cx));
            if *overridden && !matches!(kind, VariableKind::Other(_)) {
                let class_value = compact_json(default);
                rows.push(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            t!("LevelEditor.ClassOverride.ClassValue", value = class_value)
                                .to_string(),
                        )
                        .into_any_element(),
                );
            }
        }

        if view.variables.is_empty() && view.resolved {
            rows.push(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("This class has no script variables.")
                    .into_any_element(),
            );
        }

        // Every component slot of the class, grouped by slot, including the
        // slots the class places on generated child objects -- whose
        // overrides were otherwise only visible with that child selected.
        // Overridden properties get the same marker and revert.
        if !view.slots.is_empty() {
            rows.push(
                div()
                    .pt_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child("Component overrides")
                    .into_any_element(),
            );
        }
        let any_override = view.variables.iter().any(|var| var.overridden)
            || view
                .slots
                .iter()
                .any(|slot| slot.removed || !slot.overridden.is_empty());
        let child_names: std::collections::HashMap<String, String> = {
            let scene = self.scene_db.read_traced();
            view.slots
                .iter()
                .filter_map(|slot| slot.object_id.as_ref())
                .filter(|id| **id != object_id)
                .filter_map(|id| {
                    crate::scene_edit::objects::get_object_name(&scene.world, id)
                        .map(|name| (id.clone(), name))
                })
                .collect()
        };
        for slot in &view.slots {
            rows.push(self.render_slot_overrides(slot, &object_id, &child_names, cx));
        }

        Some(
            v_flex()
                .w_full()
                .gap_2()
                .p_3()
                .bg(cx.theme().sidebar)
                .rounded(px(8.0))
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::Code).small())
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(cx.theme().foreground)
                                .child(format!("Class: {}", view.class_name)),
                        )
                        .when(any_override, |el| {
                            el.child(
                                ui::button::Button::new("apply-class-overrides")
                                    .label(t!("LevelEditor.ApplyToClass.All").to_string())
                                    .xsmall()
                                    .ghost()
                                    .tooltip(t!("LevelEditor.ApplyToClass.AllTooltip").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ask_apply_to_class(
                                            pulsar_class::ApplySelection::All,
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .when(any_override, |el| {
                            let oid = object_id.clone();
                            let class = view.class_name.clone();
                            el.child(
                                ui::button::Button::new("reset-class-overrides")
                                    .label("Reset all")
                                    .xsmall()
                                    .ghost()
                                    .tooltip("Put every variable and component back to the class (one undo step)")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ask_reset_class_overrides(&oid, &class, window, cx);
                                    })),
                            )
                        }),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// Ask, then put everything the object overrides back to its class.
    pub(crate) fn ask_reset_class_overrides(
        &mut self,
        object_id: &str,
        class: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = Confirmation::new(t!("LevelEditor.ResetClass.Title").to_string())
            .message(t!("LevelEditor.ResetClass.Message", class = class).to_string())
            .ok_text(t!("LevelEditor.ResetClass.Reset").to_string())
            .danger();
        let id = object_id.to_string();
        let confirm = self.confirm.clone();
        confirm.ask(what, window, cx, move |this, _, cx| {
            execute_command(
                &mut this.state_arc.write(),
                SceneCommand::ResetClassOverrides { id },
            );
            cx.notify();
        });
        cx.notify();
    }

    /// One class slot on the instance root's card: its component class,
    /// which object carries it, and each overridden property with a revert
    /// (`RevertClassSlot` by dot path). A slot the instance removed can be
    /// restored whole.
    fn render_slot_overrides(
        &self,
        slot: &crate::scene_edit::classes::ClassSlotView,
        root_id: &str,
        child_names: &std::collections::HashMap<String, String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let place = match slot.object_id.as_deref() {
            None => "removed".to_string(),
            Some(id) if id == root_id => "on this object".to_string(),
            Some(id) => format!(
                "on {}",
                child_names.get(id).map(String::as_str).unwrap_or(id)
            ),
        };
        let header = h_flex()
            .w_full()
            .gap_1()
            .items_center()
            .child(Icon::new(IconName::Component).xsmall().text_color(muted))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().foreground)
                    .child(slot.class_name.clone()),
            )
            .child(div().text_xs().text_color(muted).child(place));

        let revert = |path: Option<String>| {
            let state_arc = self.state_arc.clone();
            let root = root_id.to_string();
            let slot_id = slot.slot_id.clone();
            Arc::new(move |_window: &mut Window, _cx: &mut App| {
                execute_command(
                    &mut state_arc.write(),
                    SceneCommand::RevertClassSlot {
                        id: root.clone(),
                        slot_id: slot_id.clone(),
                        path: path.clone(),
                    },
                );
            }) as Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>
        };

        let mut body: Vec<AnyElement> = Vec::new();
        if slot.removed {
            let row = ui_common::decorate_property_override(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Removed on this instance")
                    .into_any_element(),
                SharedString::from(format!("restore-slot-{}", slot.slot_id)),
                &ui_common::PropertyOverride {
                    overridden: true,
                    tooltip: CLASS_DEFAULT,
                    on_revert: Some(revert(None)),
                },
                cx,
            );
            body.push(self.with_apply(
                row,
                format!("apply-slot-{}", slot.slot_id),
                Some(pulsar_class::ApplySelection::Slot {
                    slot_id: slot.slot_id.clone(),
                    path: None,
                }),
                cx,
            ));
        } else if slot.overridden.is_empty() {
            body.push(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Matches the class")
                    .into_any_element(),
            );
        } else {
            for prop in &slot.overridden {
                let row = h_flex()
                    .w_full()
                    .justify_between()
                    .gap_2()
                    .child(div().text_xs().text_color(muted).child(prop.path.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_right()
                            .text_color(muted)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(
                                t!(
                                    "LevelEditor.ClassOverride.ClassValue",
                                    value = compact_json(&prop.default)
                                )
                                .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .max_w(px(160.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(compact_json(&prop.value)),
                    )
                    .into_any_element();
                let row = ui_common::decorate_property_override(
                    row,
                    SharedString::from(format!("revert-slot-{}-{}", slot.slot_id, prop.path)),
                    &ui_common::PropertyOverride {
                        overridden: true,
                        tooltip: CLASS_DEFAULT,
                        on_revert: Some(revert(Some(prop.path.clone()))),
                    },
                    cx,
                );
                body.push(self.with_apply(
                    row,
                    format!("apply-slot-{}-{}", slot.slot_id, prop.path),
                    Some(pulsar_class::ApplySelection::Slot {
                        slot_id: slot.slot_id.clone(),
                        path: Some(prop.path.clone()),
                    }),
                    cx,
                ));
            }
        }

        v_flex()
            .w_full()
            .gap_1()
            .pl_1()
            .child(header)
            .children(body)
            .into_any_element()
    }
}

/// A JSON value as one short line for an override row.
pub(super) fn compact_json(value: &serde_json::Value) -> String {
    let text = match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.chars().count() > 48 {
        format!("{}…", text.chars().take(47).collect::<String>())
    } else {
        text
    }
}

/// For each attached facade (`Presentation::Facade`), by index, the
/// attached instances nested under it whose class it requires: shown in its
/// card, not as cards of their own.
pub(crate) fn facade_members(
    attached: &[ComponentInstance],
) -> std::collections::BTreeMap<usize, Vec<usize>> {
    let mut members = std::collections::BTreeMap::new();
    for (idx, component) in attached.iter().enumerate() {
        let Some(registration) = pulsar_world_registry::world_component(&component.class_name)
        else {
            continue;
        };
        if registration.presentation != pulsar_world_registry::Presentation::Facade {
            continue;
        }
        let nested: Vec<usize> = attached
            .iter()
            .enumerate()
            .filter(|(_, other)| {
                parent_index(other) == Some(idx)
                    && registration.requires.contains(&other.class_name.as_str())
            })
            .map(|(member, _)| member)
            .collect();
        members.insert(idx, nested);
    }
    members
}

/// The index of the instance `component` is nested under, if any.
pub(crate) fn parent_index(component: &ComponentInstance) -> Option<usize> {
    component
        .data
        .get("__parent_index")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
}

#[cfg(test)]
mod slot_override_tests {
    use super::compact_json;
    use serde_json::json;

    #[test]
    fn values_are_shortened_for_one_line() {
        assert_eq!(compact_json(&json!("text")), "text");
        assert_eq!(compact_json(&json!([1.0, 0.5])), "[1.0,0.5]");
        let long = compact_json(&json!("x".repeat(100)));
        assert_eq!(long.chars().count(), 48);
        assert!(long.ends_with('…'));
    }
}
