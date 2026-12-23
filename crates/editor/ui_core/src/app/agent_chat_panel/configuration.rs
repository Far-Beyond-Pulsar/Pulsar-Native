use super::*;
use super::{provider_form::ProviderForm, provider_selection::ModelDiscovery};
use pulsar_settings::editor::ai;
use rust_i18n::t;
use ui::{
    confirm::{ConfirmHost, Confirmation},
    input::{InputEvent, InputState},
    popup_menu::PopupMenuExt as _,
};

#[derive(Default)]
struct ChatPanels {
    active: Option<WeakEntity<AgentChatPanel>>,
    panels: Vec<WeakEntity<AgentChatPanel>>,
}
impl Global for ChatPanels {}

pub(super) fn register_panel(panel: Entity<AgentChatPanel>, cx: &mut App) {
    if cx.try_global::<ChatPanels>().is_none() {
        cx.set_global(ChatPanels::default());
    }
    cx.update_global(|state: &mut ChatPanels, _| {
        state.panels.retain(|entity| entity.upgrade().is_some());
        state.active = Some(panel.downgrade());
        state.panels.push(panel.downgrade());
    });
}

pub(super) fn active_panel(cx: &App) -> Option<Entity<AgentChatPanel>> {
    let state = cx.try_global::<ChatPanels>()?;
    state
        .active
        .as_ref()
        .and_then(WeakEntity::upgrade)
        .or_else(|| state.panels.iter().rev().find_map(WeakEntity::upgrade))
}

pub(super) fn show_settings(panel: Entity<AgentChatPanel>, cx: &mut App) {
    cx.update_global(|state: &mut ChatPanels, _| state.active = Some(panel.downgrade()));
    // This runs inside the panel's own click listener, so the panel is still under a
    // mutable lease. Opening the settings window draws it synchronously (wgpui's
    // `App::open_window` renders once before returning), and the AI page reads this
    // panel back (`AiConnections::render`), which would panic on the double lease.
    // Defer until after the current update completes (#2342).
    cx.defer(move |cx| ui_settings::EditorSettingsWindow::open_page(ai::TITLE, cx));
}

pub(crate) fn build_ai_connections(
    confirm: ConfirmHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    if cx.try_global::<ChatPanels>().is_none() {
        cx.set_global(ChatPanels::default());
    }
    cx.new(|cx: &mut Context<AiConnections>| {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter models"));
        let provider_search = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search connections and providers"));
        for input in [&search, &provider_search] {
            cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        cx.observe_global::<ChatPanels>(|this, cx| {
            this.bind_panel(cx);
            cx.notify();
        })
        .detach();
        let mut page = AiConnections {
            confirm,
            view: ProviderView::default(),
            search,
            provider_search,
            panel: None,
            observed: None,
            inspected: None,
            error: None,
            setup: None,
        };
        page.bind_panel(cx);
        page
    })
    .into()
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ProviderView {
    #[default]
    Connected,
    All,
    Templates,
}

impl ProviderView {
    fn includes(self, state: Option<&ProviderState>) -> bool {
        match self {
            Self::Connected => state == Some(&ProviderState::Ready),
            Self::All => state != Some(&ProviderState::Template),
            Self::Templates => state == Some(&ProviderState::Template),
        }
    }
}

pub(super) struct AiConnections {
    /// The settings window's prompts.
    confirm: ConfirmHost,
    pub(super) view: ProviderView,
    search: Entity<InputState>,
    provider_search: Entity<InputState>,
    pub(super) panel: Option<WeakEntity<AgentChatPanel>>,
    observed: Option<Subscription>,
    pub(super) inspected: Option<String>,
    error: Option<String>,
    pub(super) setup: Option<ProviderForm>,
}

impl AiConnections {
    fn bind_panel(&mut self, cx: &mut Context<Self>) {
        let panel = active_panel(cx);
        if panel == self.panel.as_ref().and_then(WeakEntity::upgrade) {
            return;
        }
        self.inspected = None;
        self.setup = None;
        self.observed = panel
            .as_ref()
            .map(|panel| cx.observe(panel, |_, _, cx| cx.notify()));
        self.panel = panel.map(|entity| entity.downgrade());
    }

    fn choose_model(
        &mut self,
        key: &'static str,
        choice: Option<(&str, &str)>,
        cx: &mut Context<Self>,
    ) {
        self.error = super::settings::save_model_choice(key, choice)
            .err()
            .map(|err| err.to_string());
        if self.error.is_none() {
            if let Some(panel) = self.panel.as_ref().and_then(WeakEntity::upgrade) {
                panel.update(cx, |panel, cx| {
                    panel.cancel_next_steps(cx);
                    if key == ai::CHAT_MODEL {
                        panel.apply_saved_model(cx);
                    }
                    cx.notify();
                });
            }
        }
        cx.notify();
    }

    fn switch_view(&mut self, view: ProviderView, window: &mut Window, cx: &mut Context<Self>) {
        if self.view == view || self.setup.as_ref().is_some_and(|form| form.busy) {
            return;
        }
        self.view = view;
        self.inspected = None;
        self.setup = None;
        for state in [&self.provider_search, &self.search] {
            state.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn provider_mark(provider: &ProviderDefinition, theme: &ui::Theme) -> impl IntoElement {
        let initial = provider.label.chars().next().unwrap_or('?').to_string();
        h_flex()
            .size(px(25.))
            .flex_none()
            .justify_center()
            .rounded(theme.radius)
            .bg(theme.list_hover)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(match &provider.logo {
                Some(logo) => img(logo.clone())
                    .size(px(17.))
                    .with_fallback(move || div().child(initial.clone()).into_any_element())
                    .into_any_element(),
                None => div().child(initial).into_any_element(),
            })
    }

    fn provider_rows(
        &self,
        panel: &AgentChatPanel,
        picked: Option<&str>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let busy = self.setup.as_ref().is_some_and(|form| form.busy);
        let query = self.provider_search.read(cx).value().trim().to_lowercase();
        let matching = panel.provider_catalog.iter().filter(|provider| {
            self.view.includes(panel.provider_states.get(provider.id))
                && (query.is_empty()
                    || provider.label.to_lowercase().contains(&query)
                    || provider.id.to_lowercase().contains(&query))
        });
        let groups = [
            (
                "Saved connections",
                matching
                    .clone()
                    .filter(|provider| provider.deletable)
                    .collect::<Vec<_>>(),
            ),
            (
                "Connection templates",
                matching
                    .clone()
                    .filter(|provider| {
                        panel.provider_states.get(provider.id) == Some(&ProviderState::Template)
                    })
                    .collect::<Vec<_>>(),
            ),
            (
                "Built-in providers",
                matching
                    .filter(|provider| {
                        !provider.deletable
                            && panel.provider_states.get(provider.id)
                                != Some(&ProviderState::Template)
                    })
                    .collect::<Vec<_>>(),
            ),
        ];
        let empty = groups.iter().all(|(_, entries)| entries.is_empty());
        v_flex()
            .id("ai-providers")
            .max_h(px(360.))
            .overflow_y_scroll()
            .gap_2()
            .when(empty, |el| {
                el.child(
                    div()
                        .px_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(if self.view == ProviderView::Templates {
                            "No templates found."
                        } else {
                            "No providers found."
                        }),
                )
            })
            .children(
                groups
                    .into_iter()
                    .filter(|(_, providers)| !providers.is_empty())
                    .map(|(label, providers)| {
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .px_2()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.muted_foreground)
                                    .child(label),
                            )
                            .children(providers.into_iter().map(|provider| {
                                let id = provider.id;
                                let status = match panel.provider_states.get(id) {
                                    Some(ProviderState::Ready) if provider.deletable => "Saved",
                                    Some(ProviderState::Ready)
                                        if matches!(provider.kind, ProviderKind::Local) =>
                                    {
                                        "Local"
                                    }
                                    Some(ProviderState::Ready) => "Ready",
                                    Some(ProviderState::Unconfigured) => "Setup required",
                                    Some(ProviderState::Template) => "Template",
                                    _ => "Unavailable",
                                };
                                h_flex()
                                    .id((ElementId::from("ai-provider"), id))
                                    .w_full()
                                    .gap_2()
                                    .min_h(px(34.))
                                    .px_2()
                                    .rounded(theme.radius)
                                    .cursor_pointer()
                                    .when(picked == Some(id), |el| el.bg(theme.list_active))
                                    .hover(|style| style.bg(theme.list_hover))
                                    .child(Self::provider_mark(provider, &theme))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(provider.label),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(status),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if busy {
                                            return;
                                        }
                                        this.inspected = Some(id.to_owned());
                                        if this.setup.as_ref().is_some_and(|form| form.id != id) {
                                            this.setup = None;
                                        }
                                        this.search.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        if let Some(panel) =
                                            this.panel.as_ref().and_then(WeakEntity::upgrade)
                                        {
                                            panel.update(cx, |panel, cx| {
                                                if let Some(index) = panel
                                                    .provider_catalog
                                                    .iter()
                                                    .position(|entry| {
                                                        entry.id == id && entry.models.is_empty()
                                                    })
                                                {
                                                    panel.fetch_models_in_background(index, cx);
                                                }
                                            });
                                        }
                                        cx.notify();
                                    }))
                            }))
                    }),
            )
    }

    fn models(
        &self,
        provider: &ProviderDefinition,
        panel: &AgentChatPanel,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = provider.id;
        let state = panel.provider_states.get(id);
        let busy = panel.is_request_in_flight || self.setup.as_ref().is_some_and(|form| form.busy);
        let ready = state == Some(&ProviderState::Ready);
        let discovery = panel.model_discovery.get(id);
        let loading = matches!(discovery, Some(ModelDiscovery::Loading));
        let saved = provider.deletable;
        let can_configure = !panel.config_fields_for(id).is_empty()
            && !matches!(state, Some(ProviderState::Disabled) | None);
        let template = state == Some(&ProviderState::Template);
        let theme = cx.theme().clone();
        let chat_model = panel
            .active_provider()
            .zip(panel.active_model())
            .map(|(p, m)| (p.id, m.id));
        let helper = super::settings::model_choice(ai::SUGGESTION_MODEL);
        let query = self.search.read(cx).value().trim().to_lowercase();
        let models = provider
            .models
            .iter()
            .filter(|model| {
                query.is_empty()
                    || model.label.to_lowercase().contains(&query)
                    || model.id.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>();
        v_flex()
            .gap_2()
            .min_w_0()
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(Self::provider_mark(provider, &theme))
                            .child(
                                div()
                                    .font_semibold()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(provider.label),
                            ),
                    )
                    .when(ready && !busy, |el| {
                        el.child(
                            Button::new("ai-discover-models")
                                .small()
                                .label(if loading {
                                    "Discovering…"
                                } else {
                                    "Refresh models"
                                })
                                .disabled(loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(panel) =
                                        this.panel.as_ref().and_then(WeakEntity::upgrade)
                                    {
                                        panel.update(cx, |panel, cx| {
                                            if let Some(index) = panel
                                                .provider_catalog
                                                .iter()
                                                .position(|provider| provider.id == id)
                                            {
                                                panel.fetch_models_in_background(index, cx);
                                            }
                                        });
                                    }
                                })),
                        )
                    })
                    .when(!busy && can_configure, |el| {
                        el.child(
                            Button::new("ai-set-up")
                                .small()
                                .label(if template {
                                    "Add connection"
                                } else if state == Some(&ProviderState::Ready) {
                                    "Edit setup"
                                } else {
                                    "Set up"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(panel) =
                                        this.panel.as_ref().and_then(WeakEntity::upgrade)
                                    {
                                        this.provider_search.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        this.setup = Some(panel.update(cx, |panel, cx| {
                                            ProviderForm::new(panel, id, window, cx)
                                        }));
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(!busy && saved, |el| {
                        el.child(
                            Button::new("ai-remove-connection")
                                .small()
                                .ghost()
                                .icon(IconName::Trash)
                                .tooltip("Remove connection")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let Some(panel) =
                                        this.panel.as_ref().and_then(WeakEntity::upgrade)
                                    else {
                                        return;
                                    };
                                    let what = Confirmation::new(
                                        t!("AiConnections.Remove.Title").to_string(),
                                    )
                                    .message(t!("AiConnections.Remove.Message").to_string())
                                    .ok_text(t!("AiConnections.Remove.Remove").to_string())
                                    .danger();
                                    this.confirm.ask(what, window, cx, move |view, _, cx| {
                                        let result = panel.update(cx, |panel, cx| {
                                            panel.delete_custom_provider(id, cx)
                                        });
                                        view.error = result.err().map(|err| err.to_string());
                                        cx.notify();
                                    });
                                })),
                        )
                    }),
            )
            .children(match discovery {
                Some(ModelDiscovery::Failed(error)) => Some(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .whitespace_normal()
                        .child(error.clone()),
                ),
                _ => None,
            })
            .when(!ready, |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(if template {
                            "Create a named connection using this template."
                        } else if can_configure {
                            "Complete provider setup to discover its models."
                        } else {
                            "This provider is unavailable in the editor."
                        }),
                )
            })
            .when(ready && !provider.models.is_empty(), |el| {
                el.child(TextInput::new(&self.search).w_full().small())
            })
            .when(ready && models.is_empty(), |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(if loading {
                            "Discovering models…"
                        } else if provider.models.is_empty() {
                            "No models discovered yet."
                        } else {
                            "No matching models."
                        }),
                )
            })
            .when(ready, |el| {
                el.child(
                    v_flex()
                        .id("ai-model-results")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .gap_1()
                        .children(models.into_iter().map(|model| {
                            let model_id = model.id;
                            let is_chat = chat_model == Some((id, model_id));
                            let is_helper = helper
                                .as_ref()
                                .map_or(is_chat, |(p, m)| p == id && m == model_id);
                            let usage = match (is_chat, is_helper) {
                                (true, true) => Some("Chat and Suggestions"),
                                (true, false) => Some("Chat"),
                                (false, true) => Some("Suggestions"),
                                _ => None,
                            };
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .p_2()
                                .border_1()
                                .border_color(theme.border)
                                .rounded(theme.radius)
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .line_clamp(2)
                                        .child(model.label),
                                )
                                .children(usage.map(|usage| {
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(usage)
                                }))
                        })),
                )
            })
            .into_any_element()
    }

    fn model_use(
        &self,
        panel: &AgentChatPanel,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let is_chat = key == ai::CHAT_MODEL;
        let selected = super::settings::model_choice(key).or_else(|| {
            if is_chat {
                panel
                    .active_provider()
                    .zip(panel.active_model())
                    .map(|(provider, model)| (provider.id.to_owned(), model.id.to_owned()))
            } else {
                None
            }
        });
        let options: Vec<_> = panel
            .provider_catalog
            .iter()
            .filter(|provider| {
                panel.provider_states.get(provider.id) == Some(&ProviderState::Ready)
                    && !provider.models.is_empty()
            })
            .map(|provider| (provider.id, provider.label, provider.models.clone()))
            .collect();
        let current = selected
            .as_ref()
            .map(|(provider_id, model_id)| {
                let provider = panel.provider_catalog.iter().find(|p| p.id == provider_id);
                let model = provider.and_then(|p| p.models.iter().find(|m| m.id == model_id));
                format!(
                    "{} · {}",
                    provider.map_or(provider_id.as_str(), |p| p.label),
                    model.map_or(model_id.as_str(), |m| m.label)
                )
            })
            .unwrap_or_else(|| {
                if is_chat {
                    "No model selected".into()
                } else {
                    "Same as chat".into()
                }
            });
        let view = cx.entity().downgrade();
        let theme = cx.theme();
        h_flex()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap_2()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex().child(div().font_semibold().child(label)).child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
            )
            .child(
                Button::new(key)
                    .w(px(320.))
                    .max_w_full()
                    .small()
                    .label(current)
                    .icon(IconName::ChevronDown)
                    .disabled(options.is_empty() && (is_chat || selected.is_none()))
                    .popup_menu(move |mut menu, _, _| {
                        menu = menu.scrollable().max_h(px(320.)).max_w(px(420.));
                        if !is_chat {
                            let view = view.clone();
                            let inherit = move |_: &mut Window, cx: &mut App| {
                                let _ =
                                    view.update(cx, |this, cx| this.choose_model(key, None, cx));
                            };
                            menu = if selected.is_none() {
                                menu.menu_handler_with_icon(
                                    "Same as chat",
                                    IconName::Check,
                                    inherit,
                                )
                            } else {
                                menu.menu_handler("Same as chat", inherit)
                            };
                        }
                        for (provider, name, models) in &options {
                            let provider = *provider;
                            menu = menu.separator().label(*name);
                            for model in models.iter() {
                                let id = model.id;
                                let view = view.clone();
                                let select = move |_: &mut Window, cx: &mut App| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.choose_model(key, Some((provider, id)), cx)
                                    });
                                };
                                menu = if selected
                                    .as_ref()
                                    .is_some_and(|(p, m)| p == provider && m == id)
                                {
                                    menu.menu_handler_with_icon(
                                        model.label,
                                        IconName::Check,
                                        select,
                                    )
                                } else {
                                    menu.menu_handler(model.label, select)
                                };
                            }
                        }
                        menu
                    }),
            )
    }
}

impl AgentChatPanel {
    pub(super) fn inherit_provider_catalog(&mut self, source: &Self) {
        if self.provider_generation != source.provider_generation {
            return;
        }
        let active_provider = self.active_provider().map(|provider| provider.id);
        let active_model = self.active_model().map(|model| model.id);
        let mut registry = agent_chat_core::ProviderRegistry::new();
        for (_, provider) in source.provider_registry.all() {
            registry.register(provider.clone());
        }
        self.model_discovery.retain(|id, _| {
            self.provider_registry
                .get(id)
                .zip(registry.get(id))
                .is_some_and(|(previous, current)| Arc::ptr_eq(previous, current))
        });
        self.provider_registry = registry;
        self.provider_entries = source.provider_entries.clone();
        self.provider_states = source.provider_states.clone();
        self.provider_instances = source.provider_instances.clone();
        self.provider_catalog = source.provider_catalog.clone();
        self.active_provider_ix = self
            .provider_catalog
            .iter()
            .position(|provider| Some(provider.id) == active_provider)
            .unwrap_or(0);
        self.active_model_ix = self
            .active_provider()
            .and_then(|provider| {
                provider
                    .models
                    .iter()
                    .position(|model| Some(model.id) == active_model)
            })
            .unwrap_or(0);
    }

    pub(super) fn share_provider_catalog(&self, cx: &mut Context<Self>) {
        let current = cx.entity();
        let peers = cx
            .try_global::<ChatPanels>()
            .map(|state| state.panels.clone())
            .unwrap_or_default();
        for peer in peers
            .into_iter()
            .filter_map(|entity| entity.upgrade())
            .filter(|peer| *peer != current)
        {
            peer.update(cx, |peer, cx| {
                peer.inherit_provider_catalog(self);
                peer.apply_saved_model(cx);
                cx.notify();
            });
        }
    }
}

impl Render for AiConnections {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.bind_panel(cx);
        let theme = cx.theme().clone();
        let Some(panel) = self.panel.as_ref().and_then(WeakEntity::upgrade) else {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Open a project to configure model connections.")
                .into_any_element();
        };
        let chat = panel.read(cx);
        let visible = |provider: &&ProviderDefinition| {
            self.view.includes(chat.provider_states.get(provider.id))
        };
        let picked = self
            .inspected
            .as_deref()
            .and_then(|id| {
                chat.provider_catalog
                    .iter()
                    .filter(visible)
                    .find(|p| p.id == id)
            })
            .or_else(|| chat.active_provider().filter(visible))
            .or_else(|| chat.provider_catalog.iter().find(visible));
        let busy = self.setup.as_ref().is_some_and(|form| form.busy);
        let form = self.render_provider_form(cx);
        let narrow = window.viewport_size().width < px(900.);
        v_flex()
            .debug_selector(|| "ai-connections".into())
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        v_flex()
                            .child(div().font_semibold().child("Connections"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Set up providers and browse their available models."),
                            ),
                    )
                    .child(
                        Button::new("ai-add-connection")
                            .small()
                            .primary()
                            .label("Add connection")
                            .icon(IconName::Plus)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_view(ProviderView::Templates, window, cx);
                                this.provider_search
                                    .read(cx)
                                    .focus_handle(cx)
                                    .focus(window, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_start()
                    .when(narrow, |el| el.flex_col())
                    .child(
                        v_flex()
                            .w(if narrow { relative(1.) } else { relative(0.38) })
                            .min_w_0()
                            .gap_2()
                            .border_1()
                            .border_color(theme.border)
                            .rounded(theme.radius_lg)
                            .p_2()
                            .child(
                                h_flex().gap_1().flex_wrap().children(
                                    [
                                        (ProviderView::Connected, "Connected"),
                                        (ProviderView::All, "All providers"),
                                        (ProviderView::Templates, "Templates"),
                                    ]
                                    .into_iter()
                                    .map(|(view, label)| {
                                        let button =
                                            Button::new(label).xsmall().label(label).disabled(busy);
                                        let button = if self.view == view {
                                            button
                                        } else {
                                            button.ghost()
                                        };
                                        button.on_click(cx.listener(move |this, _, window, cx| {
                                            this.switch_view(view, window, cx)
                                        }))
                                    }),
                                ),
                            )
                            .child(TextInput::new(&self.provider_search).small().w_full())
                            .child(self.provider_rows(
                                chat,
                                picked.map(|provider| provider.id),
                                cx,
                            )),
                    )
                    .child(
                        v_flex()
                            .when(narrow, |el| el.w_full())
                            .when(!narrow, |el| el.flex_1())
                            .min_w_0()
                            .gap_2()
                            .p_2()
                            .border_1()
                            .border_color(theme.border)
                            .rounded(theme.radius_lg)
                            .children(form.or_else(|| {
                                picked.map(|provider| self.models(provider, chat, cx))
                            })),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(div().font_semibold().child("Model usage"))
                    .child(self.model_use(
                        chat,
                        ai::CHAT_MODEL,
                        "Chat",
                        "Replies in Agent Chat.",
                        cx,
                    ))
                    .child(self.model_use(
                        chat,
                        ai::SUGGESTION_MODEL,
                        "Suggestions",
                        "Background suggestions for what to do next.",
                        cx,
                    )),
            )
            .children(self.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error.clone())
            }))
            .into_any_element()
    }
}
