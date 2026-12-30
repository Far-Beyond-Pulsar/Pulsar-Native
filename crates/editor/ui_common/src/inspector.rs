//! Virtualized, searchable, collapsible inspector shared by every properties
//! panel (level editor, blueprint editor, ...).
//!
//! A host view `V` owns an [`Inspector<V>`] and tells it what to show as
//! [`CardDesc`]s (metadata only).  The inspector owns everything generic:
//! the search box, the card/category collapse state, the flattened item list
//! ([`crate::inspector_model::flatten`]), the `gpui::list` that renders only
//! the items in view, the scrollbar, and the chrome of card and category
//! headers.  The host keeps everything specific: where values come from and
//! how a property row is built, via the `render_row` callback.
//!
//! The list is `leading` host-owned rows (an object header, a transform, ...)
//! followed by the filtered cards.  Cards are never built as elements unless
//! they are on screen.

use crate::inspector_model::{
    category_color, category_default_collapsed, flatten, CardDesc, CollapseState, InspectorItem,
    Query,
};
use crate::tokens;
use gpui::{prelude::*, *};
use pulsar_reflection::prims::style;
use ui::button::{Button, ButtonVariants as _};
use ui::input::{InputEvent, InputState, TextInput};
use ui::scroll::{Scrollbar, ScrollbarState};
use ui::{h_flex, v_flex, ActiveTheme, Icon, IconName, Sizable as _};

/// The live editor for a single value chip. Keep the rest of the graph in
/// Graphy's renderer and anchor the GPUI control to the chip's window position.
pub fn pin_editor_overlay(
    chip: Bounds<Pixels>,
    canvas_bounds: Bounds<Pixels>,
    editor: AnyElement,
    close: impl Fn(&mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let control_scale = chip.size.height / ui::Size::XSmall.control_height();
    let close = std::rc::Rc::new(close);
    let close_on_escape = close.clone();
    deferred(PinEditorOverlay {
        chip,
        canvas_mask: ContentMask {
            bounds: canvas_bounds,
        },
        rem_size: window.rem_size() * control_scale,
        close,
        child: h_flex()
            .absolute()
            .w(chip.size.width)
            .min_h(chip.size.height)
            .min_w_0()
            .bg(cx.theme().background)
            .rounded_sm()
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    close_on_escape(window, cx);
                }
            })
            .child(editor)
            .into_any_element(),
    })
    .with_priority(2)
    .into_any_element()
}

struct PinEditorOverlay {
    chip: Bounds<Pixels>,
    canvas_mask: ContentMask<Pixels>,
    rem_size: Pixels,
    child: AnyElement,
    close: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
}

impl IntoElement for PinEditorOverlay {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for PinEditorOverlay {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (
            window.with_rem_size(Some(self.rem_size), |window| {
                self.child.request_layout(window, cx)
            }),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let mut origin = self.chip.origin;
        origin.y += (self.chip.size.height - bounds.size.height) * 0.5;
        window.with_content_mask(Some(self.canvas_mask), |window| {
            let hitbox =
                window.insert_hitbox(Bounds::new(origin, bounds.size), HitboxBehavior::BlockMouse);
            window.with_element_offset(origin - bounds.origin, |window| {
                window.with_rem_size(Some(self.rem_size), |window| {
                    self.child.prepaint(window, cx)
                });
            });
            hitbox
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let close = self.close.clone();
        window.on_mouse_down_outside_subtree(hitbox, move |_, window, cx| close(window, cx));
        window.with_content_mask(Some(self.canvas_mask), |window| {
            window.with_rem_size(Some(self.rem_size), |window| self.child.paint(window, cx));
        });
    }
}

/// Older graphs can carry an integer pin's value as an integral float or numeric text.
pub fn normalize_pin_value<'a>(
    value: &'a serde_json::Value,
    ty: &pulsar_reflection::RuntimeTypeInfo,
) -> std::borrow::Cow<'a, serde_json::Value> {
    use serde_json::Value;
    use std::{any::TypeId, borrow::Cow};

    let id = ty.type_id;
    if let Value::String(text) = value {
        let text = text.trim();
        let integer = if id == TypeId::of::<i64>() {
            text.parse::<i64>().ok().map(Value::from)
        } else if id == TypeId::of::<u64>() {
            text.parse::<u64>().ok().map(Value::from)
        } else if id == TypeId::of::<i32>() {
            text.parse::<i32>().ok().map(Value::from)
        } else if id == TypeId::of::<u32>() {
            text.parse::<u32>().ok().map(Value::from)
        } else {
            return Cow::Borrowed(value);
        };
        if let Some(integer) = integer {
            return Cow::Owned(integer);
        }
        if let Ok(number) = serde_json::from_str::<serde_json::Number>(text) {
            let raw = Value::Number(number);
            if let Cow::Owned(integer) = normalize_pin_value(&raw, ty) {
                return Cow::Owned(integer);
            }
        }
        return Cow::Borrowed(value);
    }
    let Value::Number(number) = value else {
        return Cow::Borrowed(value);
    };
    let Some(float) = number
        .as_f64()
        .filter(|float| number.is_f64() && float.fract() == 0.)
    else {
        return Cow::Borrowed(value);
    };
    let normalized =
        if id == TypeId::of::<i64>() && (-2_f64.powi(63)..2_f64.powi(63)).contains(&float) {
            Value::from(float as i64)
        } else if id == TypeId::of::<u64>() && (0. ..2_f64.powi(64)).contains(&float) {
            Value::from(float as u64)
        } else if id == TypeId::of::<i32>()
            && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&float)
        {
            Value::from(float as i32)
        } else if id == TypeId::of::<u32>() && (0. ..=f64::from(u32::MAX)).contains(&float) {
            Value::from(float as u32)
        } else {
            return Cow::Borrowed(value);
        };
    Cow::Owned(normalized)
}

pub fn pin_value_label(
    value: Option<&serde_json::Value>,
    ty: &pulsar_reflection::RuntimeTypeInfo,
) -> String {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return "Default…".into();
    };
    let normalized = normalize_pin_value(value, ty);
    let value: std::borrow::Cow<'_, str> = match normalized.as_ref() {
        serde_json::Value::String(text) => text.as_str().into(),
        serde_json::Value::Array(_) => "Array…".into(),
        serde_json::Value::Object(_) => "Value…".into(),
        _ => value.to_string().into(),
    };
    let mut chars = value.chars();
    let mut label: String = chars.by_ref().take(12).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    if label.is_empty() {
        "Default…".into()
    } else {
        label
    }
}

/// What the host is asked to render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectorRow {
    /// A host-owned row before the cards; `0..leading`.
    Leading(usize),
    /// One property row of `card`.
    Property { card: usize, prop: usize },
    /// Row `ix` of the rows property `prop` offers below its own row.
    Child { card: usize, prop: usize, ix: usize },
    /// The body of a `custom` card.
    Body { card: usize },
}

/// Search text and collapse state to carry to the next inspector instance
/// (for example when the selection changes).
pub struct InspectorCarry {
    collapse: CollapseState,
    search: String,
}

/// The search box's hint: fixed text, or a translation read when shown so
/// that a language switch applies to an inspector that is already open.
#[derive(Clone, Copy)]
pub enum SearchPlaceholder {
    Fixed(&'static str),
    Translated(fn() -> String),
}

impl SearchPlaceholder {
    /// The hint in the current language.
    pub fn text(self) -> SharedString {
        match self {
            Self::Fixed(text) => text.into(),
            Self::Translated(text) => text().into(),
        }
    }
}

impl From<&'static str> for SearchPlaceholder {
    fn from(text: &'static str) -> Self {
        Self::Fixed(text)
    }
}

pub struct Inspector<V: 'static> {
    search: Entity<InputState>,
    query: Query,
    collapse: CollapseState,
    cards: Vec<CardDesc>,
    /// Status lines, by card key ([`Inspector::set_card_status`]).
    statuses: std::collections::HashMap<String, String>,
    items: Vec<InspectorItem>,
    list_state: ListState,
    scroll_state: ScrollbarState,
    leading: usize,
    id: SharedString,
    accessor: fn(&mut V) -> &mut Inspector<V>,
    _search_subscription: Subscription,
    _language_subscription: Subscription,
}

/// Parses a CSS-style hex colour (`#RRGGBB` or `#RRGGBBAA`).
fn parse_hex_color(hex: &str) -> Option<Hsla> {
    let raw = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    match raw.len() {
        6 => u32::from_str_radix(raw, 16).ok().map(rgb).map(Into::into),
        8 => u32::from_str_radix(raw, 16).ok().map(rgba).map(Into::into),
        _ => None,
    }
}

impl<V: Render + 'static> Inspector<V> {
    /// `accessor` gives the inspector its own place inside the host, which is
    /// how its list and header callbacks reach it again.  `leading` is the
    /// number of host-owned rows before the cards.
    pub fn new(
        id: impl Into<SharedString>,
        placeholder: impl Into<SearchPlaceholder>,
        leading: usize,
        accessor: fn(&mut V) -> &mut Inspector<V>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let placeholder = placeholder.into();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.text()));
        // A language change is applied with the rest of the appearance
        // settings, which writes the theme global.
        let language_subscription =
            cx.observe_global_in::<ui::Theme>(window, move |this, window, cx| {
                accessor(this).search.update(cx, |input, cx| {
                    input.set_placeholder(placeholder.text(), window, cx)
                });
            });
        let subscription = cx.subscribe_in(
            &search,
            window,
            move |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = Query::new(&input.read(cx).text().to_string());
                    let inspector = accessor(this);
                    if query != inspector.query {
                        inspector.query = query;
                        inspector.relayout();
                        cx.notify();
                    }
                }
            },
        );
        Self {
            search,
            query: Query::default(),
            collapse: CollapseState::default(),
            cards: Vec::new(),
            statuses: Default::default(),
            items: Vec::new(),
            // Overdraw keeps rows just outside the viewport measured, so a
            // scroll does not pop rows in.
            list_state: ListState::new(leading, ListAlignment::Top, px(400.0)),
            scroll_state: ScrollbarState::default(),
            leading,
            id: id.into(),
            accessor,
            _search_subscription: subscription,
            _language_subscription: language_subscription,
        }
    }

    // ── State ────────────────────────────────────────────────────────────────

    /// Replace what is shown.  Call when the set of cards or their properties
    /// changed; search and collapse changes relayout by themselves.
    pub fn set_cards(&mut self, cards: Vec<CardDesc>) {
        if self.cards == cards {
            return;
        }
        self.cards = cards;
        self.relayout();
    }

    /// Start a compact panel with every card collapsed. Hosts can call this
    /// after their initial card set; user toggles remain intact afterwards.
    pub fn collapse_all(&mut self) {
        let keys = self.cards.iter().map(|card| card.key.clone());
        self.collapse.set_all_cards(keys, true);
        self.relayout();
    }

    /// Open every card (what "Expand all" does).
    pub fn expand_all(&mut self) {
        let keys = self.cards.iter().map(|card| card.key.clone());
        self.collapse.set_all_cards(keys, false);
        self.relayout();
    }

    /// Set how many rows property `prop_name` of card `card_key` offers below
    /// its own (`pulsar_reflection::VirtualRows`).  Relays out when the count
    /// changed; returns whether it did.
    pub fn set_extra_rows(&mut self, card_key: &str, prop_name: &str, count: usize) -> bool {
        let Some(prop) = self
            .cards
            .iter_mut()
            .find(|c| c.key == card_key)
            .and_then(|c| c.props.iter_mut().find(|p| p.name == prop_name))
        else {
            return false;
        };
        if prop.extra_rows == count {
            return false;
        }
        prop.extra_rows = count;
        self.relayout();
        true
    }

    /// Set the warning line under card `card_key`'s title; returns whether it
    /// changed.
    pub fn set_card_note(&mut self, card_key: &str, note: Option<String>) -> bool {
        match self.cards.iter_mut().find(|c| c.key == card_key) {
            Some(card) if card.note != note => {
                card.note = note;
                true
            }
            _ => false,
        }
    }

    /// Set the status line under card `card_key`'s title; returns whether it
    /// changed. Kept by card key, so it outlives [`Self::set_cards`].
    pub fn set_card_status(&mut self, card_key: &str, status: Option<String>) -> bool {
        match status {
            Some(status) => {
                if self.statuses.get(card_key) == Some(&status) {
                    return false;
                }
                self.statuses.insert(card_key.to_string(), status);
                true
            }
            None => self.statuses.remove(card_key).is_some(),
        }
    }

    pub fn card(&self, ix: usize) -> Option<&CardDesc> {
        self.cards.get(ix)
    }

    pub fn is_searching(&self) -> bool {
        !self.query.is_empty()
    }

    /// Search text and collapse state, for [`Self::restore`] on a new instance.
    pub fn carry_over(&self, cx: &App) -> InspectorCarry {
        InspectorCarry {
            collapse: self.collapse.clone(),
            search: self.search.read(cx).text().to_string(),
        }
    }

    pub fn restore(&mut self, carry: InspectorCarry, window: &mut Window, cx: &mut Context<V>) {
        self.collapse = carry.collapse;
        self.query = Query::new(&carry.search);
        self.search
            .update(cx, |input, cx| input.set_value(&carry.search, window, cx));
        self.relayout();
    }

    /// Recompute the item list and tell the list which range changed, so the
    /// scroll position survives a collapse or a keystroke in the search box.
    fn relayout(&mut self) {
        let items = flatten(&self.cards, &self.query, &self.collapse);
        let old = &self.items;
        let prefix = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(items[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if prefix != old.len() || prefix != items.len() {
            self.list_state.splice(
                self.leading + prefix..self.leading + old.len() - suffix,
                items.len() - prefix - suffix,
            );
        }
        self.items = items;
    }

    // ── Chrome ───────────────────────────────────────────────────────────────

    /// A property row inside its card: the card's side borders, and the
    /// category accent bar when the property has a category.
    pub fn wrap_row(&self, card: usize, prop: usize, row: AnyElement, cx: &App) -> AnyElement {
        let accent = self.cards.get(card).and_then(|c| {
            let category = c.props.get(prop)?.category.as_deref()?;
            (!category.trim().is_empty()).then(|| {
                match category_color(c, category).and_then(parse_hex_color) {
                    Some(color) => color.opacity(0.85),
                    None => cx.theme().muted_foreground.opacity(0.35),
                }
            })
        });
        // The tint goes by the property, so the rows one long value offers
        // share it and read as one block.
        let striped = prop % 2 == 1;
        div()
            .w_full()
            .bg(cx.theme().background)
            .border_l_1()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                style::table_row(h_flex(), striped, cx)
                    .w_full()
                    .px_2()
                    .gap_2()
                    .items_stretch()
                    // The bar's slot is kept without a category, so names
                    // line up from card top to bottom.
                    .child(
                        div()
                            .w(px(2.))
                            .flex_shrink_0()
                            .when_some(accent, |d, color| d.bg(color)),
                    )
                    .child(div().flex_1().min_w_0().child(row)),
            )
            .into_any_element()
    }

    fn card_header(&self, card_ix: usize, cx: &mut Context<V>) -> AnyElement {
        let accessor = self.accessor;
        let card = &self.cards[card_ix];
        let key = card.key.clone();
        let collapsed = !self.is_searching() && self.collapse.is_card_collapsed(&key);

        v_flex()
            .w_full()
            .pt_1p5()
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .px_2()
                    .py_1p5()
                    .bg(cx.theme().sidebar)
                    .border_1()
                    .border_color(cx.theme().border)
                    .when(collapsed, |d| d.rounded(px(4.0)))
                    .when(!collapsed, |d| d.rounded_t(px(4.0)))
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("{}-card-{key}", self.id)))
                            .w_full()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _event, _window, cx| {
                                    let inspector = accessor(this);
                                    inspector.collapse.toggle_card(&key);
                                    inspector.relayout();
                                    cx.notify();
                                }),
                            )
                            .child(style::chevron(!collapsed, cx))
                            .child(
                                Icon::new(IconName::Component)
                                    .size(tokens::ICON_ROW)
                                    .text_color(cx.theme().info),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(cx.theme().foreground)
                                    .child(card.title.clone()),
                            )
                            .child(
                                style::mono()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(card.props.len().to_string()),
                            ),
                    )
                    .children(self.statuses.get(&card.key).map(|status| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(status.clone())
                    }))
                    .children(
                        card.note
                            .clone()
                            .map(|note| div().text_xs().text_color(cx.theme().warning).child(note)),
                    ),
            )
            .into_any_element()
    }

    fn category_header(&self, card_ix: usize, name: &str, cx: &mut Context<V>) -> AnyElement {
        let accessor = self.accessor;
        let card = &self.cards[card_ix];
        let card_key = card.key.clone();
        let default_collapsed = category_default_collapsed(card, name);
        let collapsed = !self.is_searching()
            && self
                .collapse
                .is_category_collapsed(&card_key, name, default_collapsed);
        let color = category_color(card, name)
            .and_then(parse_hex_color)
            .unwrap_or(cx.theme().muted_foreground);
        let toggle_name = name.to_string();

        h_flex()
            .w_full()
            .min_h(px(style::ROW_HEIGHT))
            .px_2()
            .gap_2()
            .items_end()
            .pb_1()
            .bg(cx.theme().sidebar)
            .border_l_1()
            .border_r_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event, _window, cx| {
                    let inspector = accessor(this);
                    inspector
                        .collapse
                        .toggle_category(&card_key, &toggle_name, default_collapsed);
                    inspector.relayout();
                    cx.notify();
                }),
            )
            .child(style::chevron(!collapsed, cx).text_color(color))
            .child(
                // `name` stays the key; a plugin's translation is what is read.
                style::heading(&pulsar_plugins::translated(name), color)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .into_any_element()
    }

    // ── Render ───────────────────────────────────────────────────────────────

    /// The search bar above the virtual list.  `render_row` builds the rows
    /// the host owns (leading rows, properties, custom bodies); card and
    /// category headers are drawn here.
    pub fn render(
        &self,
        render_row: fn(&mut V, InspectorRow, &mut Window, &mut Context<V>) -> AnyElement,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let accessor = self.accessor;
        let leading = self.leading;
        debug_assert_eq!(
            self.list_state.item_count(),
            leading + self.items.len(),
            "list state out of step with the item list"
        );

        let list = list(
            self.list_state.clone(),
            cx.processor(move |this: &mut V, ix: usize, window, cx| {
                if ix < leading {
                    return render_row(this, InspectorRow::Leading(ix), window, cx);
                }
                let inspector = accessor(this);
                let Some(item) = inspector.items.get(ix - leading).cloned() else {
                    return div().into_any_element();
                };
                match item {
                    InspectorItem::Card { card } => inspector.card_header(card, cx),
                    InspectorItem::Category { card, name } => {
                        inspector.category_header(card, &name, cx)
                    }
                    InspectorItem::Property { card, prop } => {
                        render_row(this, InspectorRow::Property { card, prop }, window, cx)
                    }
                    InspectorItem::Child { card, prop, ix } => {
                        render_row(this, InspectorRow::Child { card, prop, ix }, window, cx)
                    }
                    InspectorItem::Body { card } => {
                        render_row(this, InspectorRow::Body { card }, window, cx)
                    }
                }
            }),
        )
        .size_full()
        .px_3()
        .pb_3();

        let no_matches = self.is_searching() && self.items.is_empty();
        let keys: Vec<String> = self.cards.iter().map(|c| c.key.clone()).collect();
        let all_collapsed =
            !keys.is_empty() && keys.iter().all(|k| self.collapse.is_card_collapsed(k));

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().child(TextInput::new(&self.search).small()))
                    .child(
                        Button::new(SharedString::from(format!("{}-toggle-all", self.id)))
                            .icon(if all_collapsed {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .ghost()
                            .tooltip(if all_collapsed {
                                "Expand all"
                            } else {
                                "Collapse all"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let inspector = accessor(this);
                                inspector
                                    .collapse
                                    .set_all_cards(keys.clone(), !all_collapsed);
                                inspector.relayout();
                                cx.notify();
                            })),
                    ),
            )
            .when(no_matches, |d| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("No matching properties"),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("{}-list", self.id)))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(list)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .w(px(12.))
                            .child(Scrollbar::vertical(&self.scroll_state, &self.list_state)),
                    ),
            )
            .into_any_element()
    }
}

impl<V: Render + 'static> Inspector<V> {
    /// Scroll the list by `distance` (positive scrolls down).
    pub fn scroll_by(&self, distance: Pixels) {
        self.list_state.scroll_by(distance);
    }

    /// Total number of list entries, leading rows included.
    pub fn item_count(&self) -> usize {
        self.list_state.item_count()
    }
}

#[cfg(test)]
mod placeholder_tests {
    use super::SearchPlaceholder;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_translated_hint_is_read_each_time_it_is_shown() {
        static SWITCHED: AtomicBool = AtomicBool::new(false);
        let hint = SearchPlaceholder::Translated(|| {
            if SWITCHED.load(Ordering::Relaxed) {
                "Suchen"
            } else {
                "Search"
            }
            .to_owned()
        });
        assert_eq!(hint.text(), "Search");
        SWITCHED.store(true, Ordering::Relaxed);
        assert_eq!(hint.text(), "Suchen");
        assert_eq!(SearchPlaceholder::from("Find").text(), "Find");
    }
}
