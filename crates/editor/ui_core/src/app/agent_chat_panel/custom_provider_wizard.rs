//! Adding, saving and deleting provider connections.
//!
//! Providers come in two flavours. A normal provider is configured in place.
//! A template (`ProviderEntry::template`, e.g. LM Studio or Ollama) is never
//! used directly: configuring it asks for a connection name first, and the
//! result is saved as a new named provider in the engine's data dir
//! (`custom_providers`), which shows in the provider list with Delete.

use super::*;
use crate::custom_providers;
use agent_chat_core::{ConfigField, ProviderConfig, ProviderInstance, ProviderInstanceConfig};
use std::sync::Arc;

/// Config key of the connection-name step shown before a template's fields.
pub(super) const CONNECTION_NAME_KEY: &str = "__connection_name";

const CONNECTION_NAME_FIELD: ConfigField = ConfigField {
    key: CONNECTION_NAME_KEY,
    label: "Connection name",
    description: "Name this connection, e.g. \"Desk GPU\". It appears in the provider list.",
    sensitive: false,
    required: true,
    placeholder: None,
};

pub(super) struct PreparedConnection {
    pub(super) provider: Arc<dyn ChatProvider>,
    instance: Option<ProviderInstanceConfig>,
    built_in_config: Option<HashMap<String, String>>,
}

#[cfg(test)]
mod tests {
    use super::{AgentChatPanel, ProviderEntry, ProviderInstanceConfig, ProviderState};
    use agent_chat_core::ProviderKind;
    use std::collections::HashMap;

    #[test]
    fn native_chat_catalog_keeps_templates_and_named_connections_distinct() {
        let template = ProviderEntry {
            id: "lm_studio",
            display_name: "LM Studio",
            kind: ProviderKind::Local,
            default_endpoint: Some("http://localhost:1234/v1"),
            config_fields: vec![],
            template: true,
        };
        let unconfigured = ProviderEntry {
            id: "test_cloud",
            display_name: "Test cloud",
            kind: ProviderKind::Cloud,
            default_endpoint: None,
            config_fields: vec![],
            template: false,
        };
        let first = ProviderInstanceConfig::new(template.id, "Desk", HashMap::new(), &[]);
        let second =
            ProviderInstanceConfig::new(template.id, "Laptop", HashMap::new(), &[&first.id]);
        let saved = vec![first, second];
        let mut entries = HashMap::from([
            (template.id.to_owned(), template.clone()),
            (unconfigured.id.to_owned(), unconfigured),
        ]);
        let mut states = HashMap::from([
            (template.id.to_owned(), ProviderState::Template),
            ("test_cloud".into(), ProviderState::Unconfigured),
        ]);
        for instance in &saved {
            entries.insert(
                instance.id.clone(),
                AgentChatPanel::instance_entry(&template, instance),
            );
            states.insert(instance.id.clone(), ProviderState::Ready);
        }
        let catalog =
            AgentChatPanel::build_provider_catalog(&entries, &states, &saved, &HashMap::new(), &[]);
        assert_eq!(catalog.len(), 4);
        assert!(
            catalog
                .iter()
                .any(|provider| provider.id == "test_cloud" && !provider.deletable)
        );
        assert!(
            catalog
                .iter()
                .any(|provider| provider.id == "lm_studio" && !provider.deletable)
        );
        for instance in saved {
            assert!(catalog.iter().any(|provider| provider.id == instance.id
                && provider.label == instance.name
                && provider.deletable));
        }
    }
}

impl AgentChatPanel {
    /// The steps of the config flow for `id`: a template asks for a name first.
    pub(super) fn config_fields_for(&self, id: &str) -> Vec<ConfigField> {
        let Some(entry) = self.provider_entries.get(id) else {
            return Vec::new();
        };
        let mut fields = entry.config_fields.clone();
        if entry.template
            || self
                .provider_instances
                .iter()
                .any(|instance| instance.id == id)
        {
            fields.insert(0, CONNECTION_NAME_FIELD);
        }
        fields
    }

    /// Create a template's provider under the instance's id and name.
    pub(super) fn instantiate_provider(
        crates: &[Box<dyn ProviderCrate>],
        instance: &ProviderInstanceConfig,
    ) -> anyhow::Result<Box<dyn ChatProvider>> {
        let provider_crate = crates
            .iter()
            .find(|c| c.entries().iter().any(|e| e.id == instance.template_id))
            .ok_or_else(|| {
                anyhow::anyhow!("unknown provider template '{}'", instance.template_id)
            })?;
        let inner = provider_crate.create(
            &instance.template_id,
            ProviderConfig {
                values: instance.values.clone(),
            },
        )?;
        Ok(Box::new(ProviderInstance::new(instance, inner)))
    }

    pub(super) fn saved_instance_values(
        &self,
        instance: &ProviderInstanceConfig,
    ) -> anyhow::Result<HashMap<String, String>> {
        Self::read_instance_values(&self.provider_entries, instance)
    }

    pub(super) fn read_instance_values(
        entries: &HashMap<String, ProviderEntry>,
        instance: &ProviderInstanceConfig,
    ) -> anyhow::Result<HashMap<String, String>> {
        if entries
            .get(&instance.template_id)
            .is_some_and(|entry| entry.config_fields.iter().any(|field| field.sensitive))
        {
            custom_providers::connection_values(instance)
        } else {
            Ok(instance.values.clone())
        }
    }

    fn separate_credentials(
        entry: &ProviderEntry,
        instance: &mut ProviderInstanceConfig,
    ) -> HashMap<String, String> {
        entry
            .config_fields
            .iter()
            .filter(|field| field.sensitive)
            .filter_map(|field| {
                instance
                    .values
                    .remove(field.key)
                    .map(|value| (field.key.to_owned(), value))
            })
            .collect()
    }

    pub(super) fn migrate_provider_credentials(
        entries: &HashMap<String, ProviderEntry>,
        instances: &mut Vec<ProviderInstanceConfig>,
    ) {
        let mut migrated = instances.clone();
        let mut changed = false;
        for instance in &mut migrated {
            let Some(entry) = entries.get(&instance.template_id) else {
                continue;
            };
            let mut sanitized = instance.clone();
            let mut legacy = Self::separate_credentials(entry, &mut sanitized);
            if legacy.is_empty() {
                continue;
            }
            let result = (|| {
                legacy.extend(custom_providers::load_credentials(&instance.id)?);
                custom_providers::store_credentials(&instance.id, &legacy)
            })();
            match result {
                Ok(()) => {
                    sanitized
                        .values
                        .insert(custom_providers::CREDENTIAL_MARKER.into(), "true".into());
                    *instance = sanitized;
                    changed = true;
                }
                Err(error) => {
                    tracing::warn!(provider = %instance.id, %error, "Could not migrate AI credentials")
                }
            }
        }
        if changed {
            match custom_providers::save_provider_instances(&migrated) {
                Ok(()) => *instances = migrated,
                Err(error) => {
                    tracing::warn!(%error, "Could not remove migrated credentials from AI connection file")
                }
            }
        }
    }

    /// The entry a saved connection is configured with: its template's
    /// fields, under the connection's id, no longer a template.
    pub(super) fn instance_entry(
        template: &ProviderEntry,
        instance: &ProviderInstanceConfig,
    ) -> ProviderEntry {
        ProviderEntry {
            id: Self::static_str(instance.id.clone()),
            display_name: Self::static_str(instance.name.clone()),
            template: false,
            ..template.clone()
        }
    }

    /// Resolve the registered provider and its configuration before a worker tests it.
    pub(super) fn prepare_connection(
        &self,
        id: &str,
        mut values: HashMap<String, String>,
    ) -> anyhow::Result<PreparedConnection> {
        values.retain(|_, value| !value.trim().is_empty());
        let name = values.remove(CONNECTION_NAME_KEY);
        let entry = self
            .provider_entries
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("Unknown provider: {id}"))?;
        let instance = if entry.template {
            let name = name.as_deref().unwrap_or(entry.display_name).trim();
            let taken: Vec<&str> = self
                .provider_instances
                .iter()
                .map(|i| i.id.as_str())
                .chain(self.provider_entries.keys().map(String::as_str))
                .collect();
            Some(ProviderInstanceConfig::new(
                id,
                name,
                values.clone(),
                &taken,
            ))
        } else {
            self.provider_instances
                .iter()
                .find(|instance| instance.id == id)
                .map(|existing| ProviderInstanceConfig {
                    name: name.unwrap_or_else(|| existing.name.clone()),
                    values: values.clone(),
                    ..existing.clone()
                })
        };
        let provider = if let Some(instance) = &instance {
            Self::instantiate_provider(&self.crate_instances, instance)?
        } else {
            let adapter = self
                .crate_instances
                .iter()
                .find(|adapter| adapter.entries().iter().any(|entry| entry.id == id))
                .ok_or_else(|| anyhow::anyhow!("Unknown provider: {id}"))?;
            adapter.create(
                id,
                ProviderConfig {
                    values: values.clone(),
                },
            )?
        };
        Ok(PreparedConnection {
            provider: Arc::from(provider),
            built_in_config: instance.is_none().then_some(values),
            instance,
        })
    }

    /// Persist the verified configuration before publishing it to the editor.
    pub(super) fn commit_connection(
        &mut self,
        ready: PreparedConnection,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<String> {
        let id = ready.provider.id().to_owned();
        if let Some(mut instance) = ready.instance {
            let template = self
                .provider_entries
                .get(&instance.template_id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("The provider template is unavailable."))?;
            let had_credentials = instance
                .values
                .remove(custom_providers::CREDENTIAL_MARKER)
                .is_some()
                || self.provider_instances.iter().any(|saved| {
                    saved.id == id
                        && saved
                            .values
                            .contains_key(custom_providers::CREDENTIAL_MARKER)
                });
            let credentials = Self::separate_credentials(&template, &mut instance);
            if !credentials.is_empty() {
                instance
                    .values
                    .insert(custom_providers::CREDENTIAL_MARKER.into(), "true".into());
            }
            let previous = if had_credentials || !credentials.is_empty() {
                let previous = custom_providers::load_credentials(&id)?;
                if !previous.is_empty() || !credentials.is_empty() {
                    custom_providers::store_credentials(&id, &credentials)?;
                }
                Some(previous)
            } else {
                None
            };
            let mut instances = self.provider_instances.clone();
            if let Some(saved) = instances.iter_mut().find(|saved| saved.id == id) {
                *saved = instance.clone();
            } else {
                instances.push(instance.clone());
            }
            if let Err(error) = custom_providers::save_provider_instances(&instances) {
                if let Some(previous) = previous.filter(|previous| previous != &credentials) {
                    if let Err(rollback) = custom_providers::store_credentials(&id, &previous) {
                        tracing::error!(provider = %id, %rollback, "Could not restore AI credentials after a failed save");
                    }
                }
                return Err(error);
            }
            self.provider_instances = instances;
            self.provider_entries
                .insert(id.clone(), Self::instance_entry(&template, &instance));
        } else if let Some(config) = ready.built_in_config.filter(|values| !values.is_empty()) {
            custom_providers::store_credentials(&id, &config)?;
        }
        self.provider_registry.register(ready.provider);
        self.provider_states
            .insert(id.clone(), ProviderState::Ready);
        if let Some(provider) = self
            .provider_catalog
            .iter_mut()
            .find(|provider| provider.id == id)
        {
            provider.models = Arc::new(Vec::new());
        }
        self.model_discovery.remove(&id);
        self.refresh_provider_catalog(cx);
        self.share_provider_catalog(cx);
        if let Some(index) = self
            .provider_catalog
            .iter()
            .position(|provider| provider.id == id)
        {
            self.fetch_models_in_background(index, cx);
        }
        self.sync_editor_llm();
        Ok(id)
    }

    /// Delete a saved connection (the provider list's Delete action).
    pub(super) fn delete_custom_provider(
        &mut self,
        provider_id: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        tracing::debug!(provider = %provider_id, "delete_custom_provider: deleting");
        let uses_store = self.provider_instances.iter().any(|saved| {
            saved.id == provider_id
                && saved
                    .values
                    .contains_key(custom_providers::CREDENTIAL_MARKER)
        });
        let mut instances = self.provider_instances.clone();
        instances.retain(|p| p.id != provider_id);
        custom_providers::save_provider_instances(&instances)?;
        let credential_removal = if uses_store {
            custom_providers::store_credentials(provider_id, &HashMap::new())
        } else {
            Ok(())
        };
        self.provider_instances = instances;
        self.provider_registry.remove(provider_id);
        self.provider_entries.remove(provider_id);
        self.provider_states.remove(provider_id);
        self.model_discovery.remove(provider_id);
        self.refresh_provider_catalog(cx);
        self.share_provider_catalog(cx);
        self.sync_editor_llm();
        use pulsar_settings::editor::ai;
        for key in [ai::CHAT_MODEL, ai::SUGGESTION_MODEL] {
            if super::settings::model_choice(key).is_some_and(|(id, _)| id == provider_id) {
                super::settings::save_model_choice(key, None)?;
            }
        }
        credential_removal
    }

    /// The provider list: every registered provider plus one "New …
    /// connection" item per template, ordered Ready, Unconfigured, templates,
    /// Disabled, alphabetical within each.
    pub(super) fn build_provider_catalog(
        entries: &HashMap<String, ProviderEntry>,
        states: &HashMap<String, ProviderState>,
        instances: &[ProviderInstanceConfig],
        old_models: &HashMap<&str, Arc<Vec<ModelDefinition>>>,
        crates: &[Box<dyn ProviderCrate>],
    ) -> Vec<ProviderDefinition> {
        let kind_of = |id: &str| match entries.get(id).map(|e| e.kind) {
            Some(agent_chat_core::ProviderKind::Local) => ProviderKind::Local,
            _ => ProviderKind::Cloud,
        };
        let logos: HashMap<_, _> = crates
            .iter()
            .flat_map(|adapter| {
                adapter
                    .entries()
                    .into_iter()
                    .filter_map(|entry| adapter.logo_svg(entry.id).map(|logo| (entry.id, logo)))
            })
            .collect();
        let mut catalog: Vec<ProviderDefinition> = entries
            .values()
            .map(|entry| ProviderDefinition {
                logo: {
                    let id = instances
                        .iter()
                        .find(|instance| instance.id == entry.id)
                        .map_or(entry.id, |instance| instance.template_id.as_str());
                    super::provider_logo::image(id, logos.get(id).copied())
                },
                id: entry.id,
                label: entry.display_name,
                kind: kind_of(entry.id),
                models: old_models
                    .get(entry.id)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(vec![])),
                deletable: instances.iter().any(|i| i.id == entry.id),
            })
            .collect();

        let state_order = |id: &str| -> u8 {
            match states.get(id) {
                Some(ProviderState::Ready) => 0,
                Some(ProviderState::Unconfigured) => 1,
                Some(ProviderState::Template) => 2,
                Some(ProviderState::Disabled) | None => 3,
            }
        };
        catalog.sort_by(|a, b| {
            state_order(a.id)
                .cmp(&state_order(b.id))
                .then_with(|| a.label.cmp(b.label))
                .then_with(|| a.id.cmp(b.id))
        });
        catalog
    }

    pub(super) fn refresh_provider_catalog(&mut self, cx: &mut Context<Self>) {
        let current_id = self.active_provider().map(|p| p.id.to_string());
        let current_model = self.active_model().map(|model| model.id);
        tracing::debug!(
            "refresh_provider_catalog: rebuilding, previous size={}",
            self.provider_catalog.len()
        );

        // Preserve models that were already fetched across catalog refreshes
        let old_models: HashMap<&str, Arc<Vec<ModelDefinition>>> = self
            .provider_catalog
            .iter()
            .map(|p| (p.id, p.models.clone()))
            .collect();
        let catalog = Self::build_provider_catalog(
            &self.provider_entries,
            &self.provider_states,
            &self.provider_instances,
            &old_models,
            &self.crate_instances,
        );

        self.provider_catalog = catalog;
        // Restore selection by provider ID — never change provider automatically
        self.active_provider_ix = current_id
            .and_then(|id| self.provider_catalog.iter().position(|p| p.id == id))
            .unwrap_or(0);
        self.active_model_ix = self
            .active_provider()
            .and_then(|provider| {
                provider
                    .models
                    .iter()
                    .position(|model| Some(model.id) == current_model)
            })
            .unwrap_or(0);
        cx.notify();
        tracing::debug!(
            count = self.provider_catalog.len(),
            "refresh_provider_catalog: built"
        );
    }
}
