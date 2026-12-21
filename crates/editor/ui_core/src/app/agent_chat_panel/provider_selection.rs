use super::*;
use editor_task_queue::{TaskDescription, TaskDuration};

#[derive(Clone)]
pub(super) enum ModelDiscovery {
    Loading,
    Failed(String),
}

impl AgentChatPanel {
    pub(super) fn active_provider(&self) -> Option<&ProviderDefinition> {
        self.provider_catalog.get(self.active_provider_ix)
    }

    pub(super) fn afk_requires_tool_model(&self) -> bool {
        self.mode == super::afk::ChatMode::Afk
            && self
                .active_model()
                .is_some_and(|model| !model.supports_tools)
    }

    pub(super) fn active_model(&self) -> Option<&ModelDefinition> {
        self.active_provider()
            .and_then(|provider| provider.models.get(self.active_model_ix))
    }

    pub(super) fn fetch_models_in_background(
        &mut self,
        provider_ix: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .provider_catalog
            .get(provider_ix)
            .map(|provider| provider.id)
        else {
            return;
        };
        if self.provider_states.get(id) != Some(&ProviderState::Ready)
            || matches!(self.model_discovery.get(id), Some(ModelDiscovery::Loading))
        {
            return;
        }
        let Some(provider) = self.provider_registry.get(id).cloned() else {
            return;
        };
        let (tx, rx) = smol::channel::bounded(1);
        self.model_discovery
            .insert(id.to_owned(), ModelDiscovery::Loading);
        let requested_provider = provider.clone();
        editor_task_queue::global().submit(
            TaskDescription::new("Discover AI models", "AI chat", TaskDuration::Short),
            move |_| {
                let result = provider.models().map_err(|error| error.to_string());
                let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
                let _ = tx.try_send(result);
                outcome
            },
        );
        cx.spawn(async move |panel, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err("Model discovery was interrupted.".into()));
            let _ = cx.update(|cx| {
                panel.update(cx, |panel, cx| {
                    if !panel
                        .provider_registry
                        .get(id)
                        .is_some_and(|current| Arc::ptr_eq(current, &requested_provider))
                    {
                        return;
                    }
                    let Some(index) = panel
                        .provider_catalog
                        .iter()
                        .position(|provider| provider.id == id)
                    else {
                        return;
                    };
                    panel.model_discovery.remove(id);
                    match result {
                        Ok(models) if !models.is_empty() => {
                            let model_id = panel.active_model().map(|model| model.id);
                            panel.provider_catalog[index].models = Arc::new(
                                models
                                    .into_iter()
                                    .map(|model| ModelDefinition {
                                        supports_tools: model.supports_tools,
                                        id: Self::static_str(model.id),
                                        label: Self::static_str(model.label),
                                        context_tokens: model.context_tokens,
                                        compact_model: model.compact_model.map(Self::static_str),
                                    })
                                    .collect(),
                            );
                            if panel.active_provider_ix == index {
                                panel.active_model_ix = panel.provider_catalog[index]
                                    .models
                                    .iter()
                                    .position(|model| Some(model.id) == model_id)
                                    .unwrap_or(0);
                            }
                            panel.apply_saved_model(cx);
                            panel.sync_editor_llm();
                            panel.share_provider_catalog(cx);
                        }
                        Ok(_) => {
                            panel.model_discovery.insert(
                                id.to_owned(),
                                ModelDiscovery::Failed(
                                    "This connection returned no models.".into(),
                                ),
                            );
                        }
                        Err(error) => {
                            panel
                                .model_discovery
                                .insert(id.to_owned(), ModelDiscovery::Failed(error));
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
}
