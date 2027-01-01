//! The Build Configurations window.
//!
//! A searchable list of the project's configurations on the left; the selected
//! one is edited on the right. Edits apply as you make them and are saved a
//! moment after the last one, so there is no Save button to forget.
//!
//! Layout of the code: this file is the window (state, actions, sidebar);
//! [`form`] holds the general / profile / advanced sections, [`platforms`] the
//! platform picker, [`steps`] the step toggles with the live pipeline preview
//! and [`cluster`] what runs on the build cluster.

mod cluster;
mod form;
pub(crate) mod installs;
mod platforms;
pub(crate) mod requirements;
mod steps;

use std::collections::{HashMap, HashSet};
use std::time::Duration;
use ui_common::chrome;
use ui_common::tokens;

use engine_state::build_config::{
    BuildConfiguration, ConfigId, PlatformFamily, TargetPlatform, build_configurations,
    ensure_loaded, persist,
};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use pulsar_platforms::Requirement;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::{ConfirmHost, Confirmation};
use ui::input::{InputEvent, InputState, TextInput};
use ui::scroll::{Scrollbar, ScrollbarState};
use ui::{ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar, h_flex, v_flex};

use crate::picker::config_icon;
use crate::text::subtitle;

/// How long after the last edit the configurations are written to disk.
const SAVE_DELAY: Duration = Duration::from_millis(350);

/// Colours the sections share, copied out of the theme so render code can use
/// them while it holds `&mut` borrows.
#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub bg: gpui::Hsla,
    pub card: gpui::Hsla,
    pub border: gpui::Hsla,
    pub muted: gpui::Hsla,
    pub primary: gpui::Hsla,
    pub danger: gpui::Hsla,
    pub warning: gpui::Hsla,
    pub hover: gpui::Hsla,
    pub active: gpui::Hsla,
}

impl Palette {
    pub(crate) fn of(cx: &App) -> Self {
        let t = cx.theme();
        Self {
            bg: t.background,
            card: t.sidebar.opacity(0.45),
            border: t.border,
            muted: t.muted_foreground,
            primary: t.primary,
            danger: t.danger,
            warning: t.warning,
            hover: t.secondary,
            active: t.list_active,
        }
    }
}

pub struct BuildConfiguratorWindow {
    focus_handle: FocusHandle,
    /// The configuration shown on the right (not necessarily the active one).
    editing: Option<ConfigId>,
    /// The configuration the text inputs were last filled from.
    synced: Option<ConfigId>,

    list_search: Entity<InputState>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    features: Entity<InputState>,
    extra_args: Entity<InputState>,
    /// The machines of the cluster section.
    machines: Entity<InputState>,
    platform_search: Entity<InputState>,
    cluster_numbers: Vec<Entity<InputState>>,

    name_error: Option<String>,
    expanded: HashSet<PlatformFamily>,
    confirm: ConfirmHost,

    persist_task: Option<Task<()>>,
    list_scroll: ScrollHandle,
    list_scroll_state: ScrollbarState,
    form_scroll: ScrollHandle,
    form_scroll_state: ScrollbarState,
    platform_scroll: ScrollHandle,
    platform_scroll_state: ScrollbarState,
    /// What each platform checked so far needs here; `None` while checking.
    requirements: HashMap<TargetPlatform, Option<Vec<Requirement>>>,
    /// What the user asked to have installed for one of them.
    installs: installs::Installs,

    _subscriptions: Vec<Subscription>,
    _watch: Task<()>,
}

impl Focusable for BuildConfiguratorWindow {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.confirm
            .focus_handle(cx)
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

/// Save the build configurations off the UI thread. Each save writes what
/// there is when it runs, after the ones asked for before it.
pub(crate) fn persist_in_background() {
    // The receiver is not needed: the write happens all the same.
    drop(editor_task_queue::writes::write(
        "Save build configurations",
        persist,
    ));
}

/// How long closing the window waits for files still being written.
const CLOSE_WRITE_WAIT: Duration = Duration::from_secs(2);

impl Drop for BuildConfiguratorWindow {
    fn drop(&mut self) {
        // Closing within the save delay must not lose the last edit, and the
        // editor may be quitting: written here.
        if self.persist_task.is_some() {
            // After a save on its way, so the two do not write at once. A write
            // that takes long (a large copy, a drive that went away) is not
            // waited out here: the edit is queued behind it, and the editor
            // waits for the queue before it ends.
            if editor_task_queue::writes::wait_timeout(CLOSE_WRITE_WAIT) {
                editor_task_queue::allow_blocking("last build configuration edit", persist);
            } else {
                persist_in_background();
            }
        }
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for BuildConfiguratorWindow {
    type Params = ();

    fn window_name() -> &'static str {
        crate::picker::CONFIGURATOR_WINDOW
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1120.0, 780.0)
    }

    fn build(_: (), window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }
}

impl BuildConfiguratorWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        ensure_loaded();
        let editing = {
            let store = build_configurations();
            let configs = store.read();
            configs
                .selected()
                .or_else(|| configs.configs().first())
                .map(|c| c.id.clone())
        };

        let input = |placeholder: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let list_search = input(t!("Build.Search.Configurations").to_string(), window, cx);
        let platform_search = input(t!("Build.Search.Platforms").to_string(), window, cx);
        let name = input(t!("Build.General.NamePlaceholder").to_string(), window, cx);
        let features = input("feature-a, feature-b".to_owned(), window, cx);
        let extra_args = input("--locked --jobs 8".to_owned(), window, cx);
        let machines = input("windows-1, windows-2".to_owned(), window, cx);
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("Build.General.DescriptionPlaceholder").to_string())
                .multi_line()
                .auto_grow(2, 5)
        });

        let changed = |this: &mut Self,
                       field: Field,
                       input: &Entity<InputState>,
                       event: &InputEvent,
                       window: &mut Window,
                       cx: &mut Context<Self>| match event {
            InputEvent::Change => this.field_changed(field, input, cx),
            InputEvent::Blur if matches!(field, Field::Name) => this.restore_name(window, cx),
            _ => {}
        };
        let (cluster_numbers, number_subscriptions) = cluster::inputs(window, cx);
        let mut subscriptions = vec![
            cx.subscribe_in(&name, window, move |t, i, e: &InputEvent, w, c| {
                changed(t, Field::Name, i, e, w, c)
            }),
            cx.subscribe_in(&description, window, move |t, i, e: &InputEvent, w, c| {
                changed(t, Field::Description, i, e, w, c)
            }),
            cx.subscribe_in(&features, window, move |t, i, e: &InputEvent, w, c| {
                changed(t, Field::Features, i, e, w, c)
            }),
            cx.subscribe_in(&extra_args, window, move |t, i, e: &InputEvent, w, c| {
                changed(t, Field::ExtraArgs, i, e, w, c)
            }),
            cx.subscribe_in(&machines, window, move |t, i, e: &InputEvent, w, c| {
                changed(t, Field::Machines, i, e, w, c)
            }),
            // Typing in either search box filters its list.
            cx.observe(&list_search, |_, _, cx| cx.notify()),
            cx.observe(&platform_search, |_, _, cx| cx.notify()),
        ];
        subscriptions.extend(number_subscriptions);

        // Keep the window in step with the store (the picker can change the
        // active configuration, another window could edit).
        let store = build_configurations();
        let watch = cx.spawn_in(window, async move |this, cx| {
            let mut seen = store.version();
            loop {
                let changed = store.changed();
                if store.version() == seen {
                    changed.await;
                }
                seen = store.version();
                if this
                    .update_in(cx, |this, window, cx| this.store_changed(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            editing,
            synced: None,
            list_search,
            name,
            description,
            features,
            extra_args,
            machines,
            platform_search,
            cluster_numbers,
            name_error: None,
            expanded: [
                PlatformFamily::Windows,
                PlatformFamily::Linux,
                PlatformFamily::MacOs,
            ]
            .into_iter()
            .collect(),
            confirm: ConfirmHost::new(cx),
            persist_task: None,
            list_scroll: ScrollHandle::new(),
            list_scroll_state: ScrollbarState::default(),
            form_scroll: ScrollHandle::new(),
            form_scroll_state: ScrollbarState::default(),
            platform_scroll: ScrollHandle::new(),
            platform_scroll_state: ScrollbarState::default(),
            requirements: HashMap::new(),
            installs: Default::default(),
            _subscriptions: subscriptions,
            _watch: watch,
        };
        this.sync_inputs(window, cx);
        this
    }

    // ── State ────────────────────────────────────────────────────────────────

    /// A copy of the configuration being edited.
    pub(crate) fn current(&self) -> Option<BuildConfiguration> {
        let id = self.editing.as_deref()?;
        build_configurations().read().get(id).cloned()
    }

    /// Edit the configuration being edited and schedule saving.
    pub(crate) fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut BuildConfiguration)) {
        let Some(id) = self.editing.clone() else {
            return;
        };
        build_configurations().update(|store| store.edit(&id, f));
        self.schedule_persist(cx);
        cx.notify();
    }

    fn schedule_persist(&mut self, cx: &mut Context<Self>) {
        self.persist_task = Some(ui_common::after_pause(SAVE_DELAY, cx, |this, _| {
            this.persist_task = None;
            persist_in_background();
        }));
    }

    /// Show `id` on the right and load its values into the inputs.
    fn set_editing(&mut self, id: ConfigId, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some(id);
        self.name_error = None;
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// Fill the text inputs from the configuration being edited, once per
    /// switch of configuration (never while typing, which would fight the
    /// cursor).
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.synced == self.editing {
            return;
        }
        self.synced = self.editing.clone();
        let config = self.current();
        let text = |f: fn(&BuildConfiguration) -> &str| {
            config.as_ref().map(|c| f(c).to_owned()).unwrap_or_default()
        };
        let values = [
            (&self.name, text(|c| &c.name)),
            (&self.description, text(|c| &c.description)),
            (&self.features, text(|c| &c.features)),
            (&self.extra_args, text(|c| &c.extra_args)),
            (
                &self.machines,
                config
                    .as_ref()
                    .map(|c| c.cluster.machines.join(", "))
                    .unwrap_or_default(),
            ),
        ];
        for (input, value) in values {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.sync_numbers(window, cx);
    }

    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = build_configurations();
        let gone = self
            .editing
            .as_deref()
            .is_none_or(|id| store.read().get(id).is_none());
        if gone {
            self.editing = {
                let configs = store.read();
                configs
                    .selected()
                    .or_else(|| configs.configs().first())
                    .map(|c| c.id.clone())
            };
            self.name_error = None;
        }
        self.sync_inputs(window, cx);
        cx.notify();
    }

    fn field_changed(&mut self, field: Field, input: &Entity<InputState>, cx: &mut Context<Self>) {
        let text = input.read(cx).value().to_string();
        let Some(config) = self.current() else { return };
        match field {
            Field::Name => {
                let trimmed = text.trim();
                let error = if trimmed.is_empty() {
                    Some(t!("Build.General.NameRequired").to_string())
                } else if build_configurations()
                    .read()
                    .name_taken(trimmed, Some(&config.id))
                {
                    Some(t!("Build.General.NameTaken").to_string())
                } else {
                    None
                };
                self.name_error = error;
                if self.name_error.is_none() && trimmed != config.name {
                    let new = trimmed.to_owned();
                    self.edit(cx, |c| c.name = new);
                } else {
                    cx.notify();
                }
            }
            Field::Description if text != config.description => {
                self.edit(cx, |c| c.description = text)
            }
            Field::Features if text != config.features => self.edit(cx, |c| c.features = text),
            Field::Machines if cluster::machines(&text) != config.cluster.machines => {
                self.edit(cx, |c| c.cluster.machines = cluster::machines(&text))
            }
            Field::ExtraArgs if text != config.extra_args => self.edit(cx, |c| c.extra_args = text),
            _ => {}
        }
    }

    /// Leaving the name field with an invalid name puts the saved one back.
    fn restore_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_error.take().is_none() {
            return;
        }
        if let Some(config) = self.current() {
            self.name
                .update(cx, |input, cx| input.set_value(config.name, window, cx));
        }
        cx.notify();
    }

    // ── Actions ──────────────────────────────────────────────────────────────

    fn new_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = build_configurations().update(|store| store.add_new());
        self.schedule_persist(cx);
        self.set_editing(id, window, cx);
        self.name.update(cx, |input, cx| input.focus(window, cx));
    }

    fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editing.clone() else {
            return;
        };
        if let Some(copy) = build_configurations().update(|store| store.duplicate(&id)) {
            self.schedule_persist(cx);
            self.set_editing(copy, window, cx);
        }
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.current() else {
            return;
        };
        let (id, name) = (config.id, config.name);
        let what = Confirmation::new(t!("Build.Configurator.DeleteTitle", name = name).to_string())
            .message(t!("Build.Configurator.DeleteMessage").to_string())
            .ok_text(t!("Build.Configurator.Delete").to_string())
            .danger();
        self.confirm.ask(what, window, cx, move |this, window, cx| {
            build_configurations().update(|store| store.remove(&id));
            this.schedule_persist(cx);
            this.store_changed(window, cx);
        });
    }

    fn make_active(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editing.clone() else {
            return;
        };
        build_configurations().update(|store| store.select(&id));
        self.schedule_persist(cx);
        cx.notify();
    }

    // ── Rendering ────────────────────────────────────────────────────────────

    fn render_sidebar(&mut self, p: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let query = self.list_search.read(cx).value().to_string();
        let (matches, total, active) = {
            let store = build_configurations();
            let store = store.read();
            let matches: Vec<BuildConfiguration> =
                store.search(&query).into_iter().cloned().collect();
            (
                matches,
                store.configs().len(),
                store.selected_id().map(str::to_owned),
            )
        };
        let editing = self.editing.clone();

        v_flex()
            .w(px(300.))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(p.border)
            .bg(p.card)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t!("Build.Configurator.Configurations").to_string()),
                    )
                    .child(
                        Button::new("bc-new")
                            .small()
                            .primary()
                            .icon(IconName::Plus)
                            .label(t!("Build.Configurator.New").to_string())
                            .tooltip(t!("Build.Configurator.NewTooltip").to_string())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_configuration(window, cx)
                            })),
                    ),
            )
            .child(
                h_flex()
                    .px_2()
                    .pb_2()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(IconName::Search)
                            .size(tokens::ICON_BUTTON)
                            .text_color(p.muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(TextInput::new(&self.list_search).small()),
                    ),
            )
            .child(
                div()
                    .id("bc-list")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .id("bc-list-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.list_scroll)
                            .py_1()
                            .when(matches.is_empty(), |el| {
                                let text = if total == 0 {
                                    t!("Build.Configurator.Empty").to_string()
                                } else {
                                    t!("Build.Search.NoConfigurationsMatch", query = query)
                                        .to_string()
                                };
                                el.child(
                                    div()
                                        .px_4()
                                        .py_4()
                                        .text_sm()
                                        .text_color(p.muted)
                                        .child(text),
                                )
                            })
                            .children(matches.iter().map(|config| {
                                let id = config.id.clone();
                                let is_editing = editing.as_deref() == Some(config.id.as_str());
                                let is_active = active.as_deref() == Some(config.id.as_str());
                                h_flex()
                                    .id(SharedString::from(format!("bc-row-{}", config.id)))
                                    .w_full()
                                    .px_3()
                                    .py_2()
                                    .gap_3()
                                    .items_center()
                                    .cursor_pointer()
                                    .bg(if is_editing {
                                        p.active
                                    } else {
                                        p.card.opacity(0.0)
                                    })
                                    .hover(|s| s.bg(p.hover))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            this.set_editing(id.clone(), window, cx)
                                        }),
                                    )
                                    .child(
                                        Icon::new(config_icon(config))
                                            .size(tokens::ICON_BAR)
                                            .text_color(p.muted),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(config.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.muted)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(subtitle(config)),
                                            ),
                                    )
                                    .when(is_active, |el| el.child(active_badge(p)))
                            })),
                    )
                    .child(Scrollbar::vertical(
                        &self.list_scroll_state,
                        &self.list_scroll,
                    )),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(p.border)
                    .text_xs()
                    .text_color(p.muted)
                    .child(if !query.is_empty() {
                        t!(
                            "Build.Configurator.Filtered",
                            shown = matches.len(),
                            total = total
                        )
                        .to_string()
                    } else if total == 1 {
                        t!("Build.Configurator.CountOne", count = total).to_string()
                    } else {
                        t!("Build.Configurator.CountMany", count = total).to_string()
                    }),
            )
            .into_any_element()
    }

    fn render_empty(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        chrome::empty_state(
            IconName::Hammer,
            t!("Build.Configurator.NoneTitle").to_string(),
            t!("Build.Configurator.NoneDescription").to_string(),
            cx,
        )
        .child(
            Button::new("bc-empty-new")
                .primary()
                .icon(IconName::Plus)
                .label(t!("Build.Configurator.Create").to_string())
                .on_click(cx.listener(|this, _, window, cx| this.new_configuration(window, cx))),
        )
        .into_any_element()
    }

    fn render_editor(
        &mut self,
        config: BuildConfiguration,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_active = build_configurations().read().selected_id() == Some(config.id.as_str());
        let header = h_flex()
            .px_6()
            .py_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .child(
                Icon::new(config_icon(&config))
                    .size(tokens::ICON_BAR)
                    .text_color(p.muted),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(config.name.clone()),
                    )
                    .child(div().text_xs().text_color(p.muted).child(subtitle(&config))),
            )
            .child(if is_active {
                active_badge(p).into_any_element()
            } else {
                Button::new("bc-activate")
                    .small()
                    .label(t!("Build.Configurator.SetActive").to_string())
                    .tooltip(t!("Build.Configurator.SetActiveTooltip").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.make_active(cx)))
                    .into_any_element()
            })
            .child(
                Button::new("bc-duplicate")
                    .small()
                    .ghost()
                    .icon(IconName::Copy)
                    .label(t!("Build.Configurator.Duplicate").to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.duplicate(window, cx))),
            )
            .child(
                Button::new("bc-delete")
                    .small()
                    .ghost()
                    .icon(IconName::Trash)
                    .label(t!("Build.Configurator.Delete").to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
            );

        let body = v_flex()
            .gap_4()
            .p_6()
            .child(self.render_general(&config, p, cx))
            .child(self.render_profile(&config, p, cx))
            .child(self.render_platforms(&config, p, cx))
            .child(self.render_steps(&config, p, cx))
            .child(self.render_cluster(&config, p, cx))
            .child(self.render_advanced(p, cx));

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(
                div()
                    .id("bc-form")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("bc-form-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.form_scroll)
                            .child(body),
                    )
                    .child(Scrollbar::vertical(
                        &self.form_scroll_state,
                        &self.form_scroll,
                    )),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum Field {
    Name,
    Description,
    Features,
    ExtraArgs,
    Machines,
}

fn active_badge(p: Palette) -> impl IntoElement {
    div()
        .px_2()
        .py_0p5()
        .rounded_full()
        .text_xs()
        .text_color(p.primary)
        .bg(p.primary.opacity(0.14))
        .child(t!("Build.Configurator.Active").to_string())
}

impl Render for BuildConfiguratorWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let config = self.current();
        let sidebar = self.render_sidebar(p, cx);
        let main = match config {
            Some(config) => self.render_editor(config, p, cx),
            None => self.render_empty(cx),
        };

        // Below the title bar, which stays usable while a question is open.
        let body = h_flex().size_full().child(sidebar).child(main);

        v_flex()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(p.bg)
            .child(
                TitleBar::new()
                    .unified_background(p.bg)
                    .child(t!("Build.Configurator.Title").to_string()),
            )
            .child(div().flex_1().min_h_0().child(self.confirm.wrap(body)))
    }
}

/// Referenced from [`crate::init`] so the linker keeps this module, and with it
/// the window's `register_window` entry, in any binary that shows the Build
/// button.
#[inline(never)]
pub fn link_anchor() -> &'static str {
    <BuildConfiguratorWindow as window_manager::PulsarWindow>::window_name()
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Bounds, TestAppContext, VisualTestContext, WindowBounds, WindowOptions,
        point, px, size,
    };

    use super::BuildConfiguratorWindow;

    /// Saves PNGs of the window, scrollbars always shown, as laid out, with
    /// the form and list scrolled and at the cluster section, when `PULSAR_BUILD_SHOTS` names a
    /// folder and a GPU adapter is available. The scrollbars inside the
    /// scrolling form (the description's, the platform list's) must sit on
    /// their own boxes' right edges.
    #[test]
    fn configurator_screenshots() {
        let Some(dir) = std::env::var_os("PULSAR_BUILD_SHOTS").map(std::path::PathBuf::from) else {
            return;
        };
        engine_state::EngineContext::new().set_global();
        let project = tempfile::tempdir().unwrap();
        engine_state::set_project_path(project.path().to_string_lossy().into_owned());
        let mut cx = TestAppContext::with_real_text_system();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
            ui::Theme::global_mut(cx).scrollbar_show = ui::scroll::ScrollbarShow::Always;
        });
        let mut view = None;
        let window = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1120.), px(1300.)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let configurator = cx.new(|cx| BuildConfiguratorWindow::new(window, cx));
                view = Some(configurator.clone());
                cx.new(|cx| ui::Root::new(configurator.into(), window, cx))
            })
            .expect("window")
        });
        let handle: gpui::AnyWindowHandle = window.into();
        let headless = gpui::headless::HeadlessWindow::attach(handle, &mut cx).expect("GPU");
        let view = view.unwrap();
        let vcx = VisualTestContext::from_window(handle, &cx);
        vcx.run_until_parked();
        std::fs::create_dir_all(&dir).unwrap();
        let save = |cx: &mut TestAppContext, name: &str| {
            for _ in 0..3 {
                headless.draw(cx, true);
            }
            let _ = headless.settle(cx);
            let (width, height) = headless.size();
            image::RgbaImage::from_raw(width, height, headless.presented())
                .expect("frame size")
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        };
        save(&mut cx, "configurator");
        let mut vcx = VisualTestContext::from_window(handle, &cx);
        view.update(&mut vcx, |view, cx| {
            view.form_scroll.set_offset(point(px(0.), px(-200.)));
            view.list_scroll.set_offset(point(px(0.), px(-60.)));
            cx.notify();
        });
        vcx.run_until_parked();
        save(&mut cx, "configurator-scrolled");
        // The cluster section, with everything it can show.
        let mut vcx = VisualTestContext::from_window(handle, &cx);
        view.update(&mut vcx, |view, cx| {
            view.edit(cx, |c| {
                c.cluster.place = engine_state::build_config::Place::Mixed;
            });
            view.form_scroll.set_offset(point(px(0.), px(-1900.)));
        });
        vcx.run_until_parked();
        save(&mut cx, "configurator-cluster");
    }
}
