use crate::custom_providers;
use agent_chat_core::{ChatMessage, ChatRole, ProviderConfig, ProviderCrate};
use gpui::*;
use std::{collections::HashMap, sync::Arc};
use ui::{
    confirm::ConfirmHost,
    dock::{DockArea, TabPanel},
    dropdown::{SearchableList, SearchableListEvent},
    input::{InputEvent, InputState},
    scroll::ScrollbarState,
    VirtualListScrollHandle,
};

use super::panel::AgentChatPanel;
use super::types::*;

impl AgentChatPanel {
    pub fn new(
        dock_area: Entity<DockArea>,
        center_tabs: Entity<TabPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut provider_registry = agent_chat_core::ProviderRegistry::new();

        // The providers the editor binary links register themselves
        // (`agent_chat_core::AgentProviderRegistration`); the panel names none.
        let crate_instances: Vec<Box<dyn ProviderCrate>> = agent_chat_core::provider_crates();

        let mut provider_states: HashMap<String, ProviderState> = HashMap::new();
        let mut provider_entries: HashMap<String, agent_chat_core::ProviderEntry> = HashMap::new();
        let disabled_providers = ["aws_bedrock", "vertex_ai"];

        for crate_impl in &crate_instances {
            let entries = crate_impl.entries();
            for entry in entries {
                // Templates aren't providers: they list as "New … connection"
                // and each saved configuration becomes its own provider below.
                if entry.template {
                    let id = entry.id.to_string();
                    provider_states.insert(id.clone(), ProviderState::Template);
                    provider_entries.insert(id, entry);
                    continue;
                }
                let values = if entry.config_fields.is_empty()
                    || disabled_providers.contains(&entry.id)
                {
                    HashMap::new()
                } else {
                    custom_providers::load_credentials(entry.id).unwrap_or_else(|error| {
                        tracing::warn!(provider = entry.id, %error, "Could not restore AI provider configuration");
                        HashMap::new()
                    })
                };
                let needs_config = entry.config_fields.iter().any(|f| {
                    f.required
                        && values
                            .get(f.key)
                            .is_none_or(|value| value.trim().is_empty())
                });
                let config = ProviderConfig { values };
                let mut state = if disabled_providers.contains(&entry.id) {
                    ProviderState::Disabled
                } else if needs_config {
                    ProviderState::Unconfigured
                } else {
                    ProviderState::Ready
                };
                if let Ok(provider) = crate_impl.create(entry.id, config) {
                    provider_registry.register(Arc::from(provider));
                } else if state == ProviderState::Ready {
                    state = ProviderState::Disabled;
                }
                provider_states.insert(entry.id.to_owned(), state);
                provider_entries.insert(entry.id.to_owned(), entry);
            }
        }

        // Saved connections (configured templates) from the engine data dir.
        // Validated lazily when selected, like every other Ready provider.
        let mut provider_instances = custom_providers::load_provider_instances();
        Self::migrate_provider_credentials(&provider_entries, &mut provider_instances);
        for instance in &provider_instances {
            let Some(template) = provider_entries.get(&instance.template_id).cloned() else {
                tracing::warn!(
                    "Saved provider '{}' uses unknown template '{}'",
                    instance.name,
                    instance.template_id
                );
                provider_states.insert(instance.id.clone(), ProviderState::Disabled);
                provider_entries.insert(
                    instance.id.clone(),
                    agent_chat_core::ProviderEntry {
                        id: Self::static_str(instance.id.clone()),
                        display_name: Self::static_str(instance.name.clone()),
                        kind: agent_chat_core::ProviderKind::Local,
                        default_endpoint: None,
                        config_fields: Vec::new(),
                        template: false,
                    },
                );
                continue;
            };
            provider_entries.insert(
                instance.id.clone(),
                Self::instance_entry(&template, instance),
            );
            let restored =
                Self::read_instance_values(&provider_entries, instance).and_then(|values| {
                    let configured = agent_chat_core::ProviderInstanceConfig {
                        values,
                        ..instance.clone()
                    };
                    anyhow::ensure!(
                        template.config_fields.iter().all(|field| !field.required
                            || configured
                                .values
                                .get(field.key)
                                .is_some_and(|value| !value.trim().is_empty())),
                        "A required configuration field is missing"
                    );
                    Self::instantiate_provider(&crate_instances, &configured)
                });
            match restored {
                Ok(provider) => {
                    provider_registry.register(Arc::from(provider));
                    provider_states.insert(instance.id.clone(), ProviderState::Ready);
                }
                Err(e) => {
                    provider_states.insert(instance.id.clone(), ProviderState::Unconfigured);
                    tracing::warn!("Saved provider '{}' failed to load: {e}", instance.name);
                }
            }
        }

        let provider_catalog = Self::build_provider_catalog(
            &provider_entries,
            &provider_states,
            &provider_instances,
            &HashMap::new(),
            &crate_instances,
        );

        let plugin_bridge = plugin_manager::global().map(|manager_lock| {
            Arc::new(std::sync::RwLock::new(
                manager_lock.read().build_tool_bridge(),
            ))
        });

        let prompt_input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line()
                .rows(2)
                .placeholder("Ask the agent…")
        });

        let chat_history_list = cx.new(|cx| {
            SearchableList::new(window, cx, Vec::<ChatHistoryEntry>::new(), |chat| {
                format!("{} ({})", chat.title, chat.id)
            })
            .with_empty_text("No chats found")
            .with_max_width(px(340.0))
            .with_max_height(px(200.0))
        });

        let subscriptions = vec![
            cx.subscribe(&prompt_input, |_, _, event: &InputEvent, cx| {
                if matches!(
                    event,
                    InputEvent::Change | InputEvent::Focus | InputEvent::Blur
                ) {
                    cx.notify();
                }
            }),
            cx.subscribe(
                &chat_history_list,
                move |this, _, event: &SearchableListEvent<ChatHistoryEntry>, cx| {
                    if let SearchableListEvent::Select(entry) = event {
                        this.load_chat_session(&entry.id, cx);
                    }
                },
            ),
        ];

        let mut this = Self {
            dock_area,
            center_tabs,
            parent_window_handle: window.window_handle(),
            focus_handle: cx.focus_handle(),
            suggestion_focus: cx.focus_handle(),
            messages_scroll_handle: VirtualListScrollHandle::new(),
            messages_scroll_state: ScrollbarState::default(),
            prompt_input,

            chat_history_entries: Vec::new(),
            chat_history_list,
            provider_catalog,
            provider_generation: pulsar_plugins::generation(),
            provider_instances,
            provider_registry,
            provider_states,
            model_discovery: HashMap::new(),
            provider_entries,
            crate_instances,
            tool_registry: agent_chat_tools::build_default_registry(),
            plugin_bridge,
            current_chat_id: String::new(),
            current_chat_created_at: 0,
            chat_storage_provider: engine_fs::virtual_fs::provider(),
            loaded_chat_project_root: None,
            active_provider_ix: 0,
            active_model_ix: 0,
            is_request_in_flight: false,
            streaming_message_ix: None,
            streaming_display_item_ix: None,
            confirm: ConfirmHost::new(cx),
            pending_tool_approvals: HashMap::new(),
            mode: Default::default(),
            active_mode: Default::default(),
            afk_retries: 0,
            messages: vec![ChatMessage {
                role: ChatRole::System,
                content: "Agent Chat is ready. Choose provider/model and ask anything about your project.".to_string(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: vec![],
            }],
            display_items: vec![],
            display_item_heights: HashMap::new(),
            cancel_tx: None,
            pending_subagent_events: std::collections::VecDeque::new(),
            is_processing_subagent_event: false,
            processing_subagent_id: None,

            show_jump_to_bottom: false,
            panel_width: px(0.0),
            history_open: None,
            avatar_url: None,
            avatar_image: None,
            next_steps: Default::default(),
            reply_info: HashMap::new(),
            reply_started: None,
            avatar_watch: None,
            copied_message: None,
            show_system_prompt: false,
            chat_being_opened: None,
            drafts: HashMap::new(),
            image_drafts: HashMap::new(),
            image_previews: Default::default(),
            image_status: None,
            image_batches: 0,
            _subscriptions: subscriptions,
        };

        this.bootstrap_chat_storage(cx);
        if let Some(existing) = super::configuration::active_panel(cx) {
            this.inherit_provider_catalog(existing.read(cx));
        }
        super::configuration::register_panel(cx.entity(), cx);
        this.apply_saved_model(cx);
        this.watch_chat_avatar(cx);
        this.sync_editor_llm();
        let initial_ix = this.active_provider_ix;
        this.fetch_models_in_background(initial_ix, cx);
        this
    }
}
