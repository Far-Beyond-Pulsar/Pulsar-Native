use super::*;
use engine_state::{ConfigValue, settings::GlobalSettings};
use pulsar_settings::editor::ai;

fn read(key: &str) -> Option<ConfigValue> {
    engine_state::settings::global_config()
        .get(pulsar_settings::editor::NS, ai::OWNER, key)
        .ok()
}

pub(super) struct ChatSettings {
    pub(super) system: String,
    pub(super) temperature: f32,
    pub(super) context_messages: usize,
    pub(super) output_tokens: u32,
}

impl ChatSettings {
    pub(super) fn load() -> Self {
        let int = |key, default, min, max| {
            read(key)
                .and_then(|value| value.as_int().ok())
                .unwrap_or(default)
                .clamp(min, max)
        };
        Self {
            system: read(ai::SYSTEM_PROMPT)
                .and_then(|value| value.as_str().ok().map(str::to_owned))
                .unwrap_or_default(),
            temperature: read(ai::TEMPERATURE)
                .and_then(|value| value.as_float().ok())
                .unwrap_or(ai::DEFAULT_TEMPERATURE)
                .clamp(0., 2.) as f32,
            context_messages: int(ai::CONTEXT_MESSAGES, ai::DEFAULT_CONTEXT_MESSAGES, 2, 200)
                as usize,
            output_tokens: int(ai::OUTPUT_TOKENS, ai::DEFAULT_OUTPUT_TOKENS, 16, 65_536) as u32,
        }
    }
}

pub(super) fn auto_next_steps() -> bool {
    read(ai::AUTOMATIC_NEXT_STEPS)
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(true)
}

pub(super) fn auto_subagent_queue() -> bool {
    read(ai::AUTOMATIC_SUBAGENT_QUEUE)
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(true)
}

pub(super) fn model_choice(key: &str) -> Option<(String, String)> {
    let value = read(key)?;
    let (provider, model) = value.as_str().ok()?.split_once('\n')?;
    Some((provider.to_owned(), model.to_owned()))
}

pub(super) fn save_model_choice(key: &str, choice: Option<(&str, &str)>) -> anyhow::Result<()> {
    let value = choice
        .map(|(provider, model)| format!("{provider}\n{model}"))
        .unwrap_or_default();
    GlobalSettings::new().set_and_save(ai::OWNER, key, value)
}

impl AgentChatPanel {
    pub(super) fn apply_saved_model(&mut self, cx: &mut Context<Self>) {
        let chat = model_choice(ai::CHAT_MODEL);
        let suggestions = model_choice(ai::SUGGESTION_MODEL);
        for (id, _) in chat.iter().chain(&suggestions) {
            if let Some(index) = self.provider_catalog.iter().position(|provider| {
                provider.id == id
                    && provider.models.is_empty()
                    && !self.model_discovery.contains_key(id)
            }) {
                self.fetch_models_in_background(index, cx);
            }
        }
        if self.is_request_in_flight {
            return;
        }
        let Some((provider, model)) = chat else {
            return;
        };
        if self.provider_states.get(&provider) != Some(&ProviderState::Ready) {
            return;
        }
        let Some(index) = self
            .provider_catalog
            .iter()
            .position(|entry| entry.id == provider)
        else {
            return;
        };
        let Some(model_index) = self.provider_catalog[index]
            .models
            .iter()
            .position(|entry| entry.id == model)
        else {
            return;
        };
        if self.active_provider_ix != index || self.active_model_ix != model_index {
            self.active_provider_ix = index;
            self.active_model_ix = model_index;
            self.sync_editor_llm();
        }
    }

    pub(super) fn saved_chat_model_status(&self) -> Option<&'static str> {
        let (provider, model) = model_choice(ai::CHAT_MODEL)?;
        if self.provider_states.get(&provider) != Some(&ProviderState::Ready) {
            return Some("Reconnect the selected provider in AI settings.");
        }
        match self.model_discovery.get(&provider) {
            Some(super::provider_selection::ModelDiscovery::Loading)
                if self
                    .provider_catalog
                    .iter()
                    .any(|entry| entry.id == provider && entry.models.is_empty()) =>
            {
                return Some("Loading the selected model…");
            }
            _ => {}
        }
        let active = self.active_provider().zip(self.active_model());
        (!active
            .is_some_and(|(entry, active_model)| entry.id == provider && active_model.id == model))
        .then_some("The selected chat model is unavailable. Check AI settings.")
    }

    pub(super) fn workbench_history(
        &self,
        message_ix: usize,
        settings: &ChatSettings,
    ) -> Vec<ChatMessage> {
        let history = &self.messages[..message_ix];
        let start = history.len().saturating_sub(settings.context_messages);
        let boundary = history
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, item)| matches!(item.role, ChatRole::User))
            .map(|(ix, _)| ix)
            .unwrap_or(0);
        let mut selected = history[..boundary]
            .iter()
            .filter(|item| matches!(item.role, ChatRole::System))
            .cloned()
            .collect::<Vec<_>>();
        if !settings.system.trim().is_empty() {
            selected.push(ChatMessage {
                role: ChatRole::System,
                content: settings.system.clone(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            });
        }
        selected.extend_from_slice(&history[boundary..]);
        selected
    }
}
