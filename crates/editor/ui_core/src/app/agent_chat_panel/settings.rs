use super::*;
use engine_state::{settings::GlobalSettings, ConfigValue};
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
    /// Repository instruction files read into each request (comma-separated,
    /// relative to the project root). Empty means "do not read any".
    pub(super) project_instructions: Vec<String>,
    pub(super) active_editor_context: bool,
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
            project_instructions: parse_instruction_list(
                &read(ai::PROJECT_INSTRUCTIONS)
                    .and_then(|value| value.as_str().ok().map(str::to_owned))
                    .unwrap_or_else(|| "AGENTS.md".to_string()),
            ),
            active_editor_context: read(ai::ACTIVE_EDITOR_CONTEXT)
                .and_then(|value| value.as_bool().ok())
                .unwrap_or(true),
        }
    }
}

/// Per-file cap for project instructions, in characters. Without it a large or
/// numerous AGENTS.md set can outweigh the dialog: compaction keeps system
/// messages and drops everything else when they alone fill the budget, which
/// would silently delete the conversation.
const PROJECT_INSTRUCTIONS_MAX_CHARS_PER_FILE: usize = 12_000;

/// Split a comma-separated instruction list into trimmed, non-empty entries.
pub(super) fn parse_instruction_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|entry| entry.trim().to_owned())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Read the repository's instruction files (AGENTS.md and the like) into one
/// block for the system prompt, so the AI follows the project's own conventions
/// without the user pasting them. Missing or unreadable files are skipped
/// silently — a project without an AGENTS.md is normal, not an error. Each file
/// is capped so instructions can never crowd out the dialog under compaction.
pub(super) fn read_project_instructions(root: &std::path::Path, entries: &[String]) -> String {
    use engine_fs::virtual_fs as fs;

    let mut blocks = Vec::new();
    for entry in entries {
        let path = root.join(entry);
        // Containment: an instruction file outside the project is not read. The
        // check canonicalises, so `..` segments cannot walk out of the tree.
        if !super::context::within_workspace(&path, root) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let text =
            super::context::truncate_chars(text.trim(), PROJECT_INSTRUCTIONS_MAX_CHARS_PER_FILE);
        if text.is_empty() {
            continue;
        }
        blocks.push(format!("### {entry}\n{text}"));
    }
    if blocks.is_empty() {
        return String::new();
    }
    format!(
        "## Project instructions\nThe following files describe this repository's conventions. \
         Follow them.\n\n{}",
        blocks.join("\n\n")
    )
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
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            });
        }
        selected.extend_from_slice(&history[boundary..]);

        // Repository instructions and the live editor context ride along after the
        // dialog, rebuilt per request so they are always current (and survive
        // compaction like the live agent state does). They read from `settings`,
        // not panel state: this is a pure function of its inputs.
        let mut trailing_system = Vec::new();
        if !settings.project_instructions.is_empty() {
            let root = engine_state::get_project_path()
                .map(std::path::PathBuf::from)
                .unwrap_or_default();
            if !root.as_os_str().is_empty() {
                let instructions = read_project_instructions(&root, &settings.project_instructions);
                if !instructions.is_empty() {
                    trailing_system.push(ChatMessage {
                        role: ChatRole::System,
                        content: instructions,
                        images: Vec::new(),
                        tool_call_id: None,
                        tool_calls: Vec::new(),
                    });
                }
            }
        }
        if settings.active_editor_context {
            // The active editor is the one flagged `is_active`; its file path is
            // what "this file" refers to. Panels without a file contribute nothing.
            let snapshot = crate::app::open_editors::snapshot_json();
            let active = snapshot
                .get("editors")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .find_map(|editor| {
                    editor
                        .get("is_active")
                        .and_then(|v| v.as_bool())?
                        .then(|| {
                            editor
                                .get("file_path")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned)
                        })
                        .flatten()
                });
            if let Some(active) = active.filter(|path| !path.is_empty()) {
                trailing_system.push(ChatMessage {
                    role: ChatRole::System,
                    content: format!(
                        "## Active editor\nThe user currently has this file open in the code \
                         editor: `{active}`. When they say \"this file\" or \"the selected code\" \
                         without naming it, use code_editor_get_selection on that path."
                    ),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: Vec::new(),
                });
            }
        }

        selected.extend(trailing_system);
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::parse_instruction_list;
    // `super::*` brings in `gpui::*`, whose `test` attribute would shadow the
    // built-in one that `#[test]` expands to, and recurse.
    use core::prelude::v1::test;

    #[test]
    fn project_instructions_parse_comma_separated_and_skip_blanks() {
        // Exercises the production parser, not a copy of it.
        assert_eq!(
            parse_instruction_list("AGENTS.md"),
            vec!["AGENTS.md".to_string()]
        );
        assert_eq!(
            parse_instruction_list(" AGENTS.md , docs/CONVENTIONS.md ,, "),
            vec!["AGENTS.md".to_string(), "docs/CONVENTIONS.md".to_string()]
        );
        assert!(parse_instruction_list("   ").is_empty());
    }

    #[test]
    fn workspace_containment_rejects_traversal_and_foreign_drives() {
        use super::super::context::within_workspace;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        // A `..` walk out of the tree must be refused even though its lexical
        // form starts with the root's components.
        assert!(!within_workspace(
            &root.join("..").join("..").join("Windows"),
            root
        ));
        // The root itself and a path inside it are allowed (canonicalised).
        assert!(within_workspace(root, root));
        assert!(within_workspace(&root.join("src"), root));
    }

    #[test]
    fn line_range_parsing_accepts_only_digit_ranges() {
        use super::super::context::is_line_range;
        assert!(is_line_range("10"));
        assert!(is_line_range("10-40"));
        assert!(!is_line_range(""));
        assert!(!is_line_range("abc"));
        assert!(!is_line_range("10-"));
        assert!(!is_line_range("-40"));
    }

    #[test]
    fn truncation_keeps_under_cap_and_annotates_over_it() {
        use super::super::context::truncate_chars;
        let short = "hello";
        assert_eq!(truncate_chars(short, 100), "hello");
        let long = "a".repeat(50);
        let cut = truncate_chars(&long, 10);
        assert!(cut.starts_with("aaaaaaaaaa"));
        assert!(cut.contains("truncated at 10 characters"));
    }

    #[test]
    fn line_range_extraction_clamps_and_rejects_bad_ranges() {
        use super::super::context::apply_line_range;
        let content = "a\nb\nc\nd\n";
        assert_eq!(apply_line_range(content, Some("2-3")).unwrap(), "b\nc");
        assert_eq!(apply_line_range(content, Some("1")).unwrap(), "a");
        // Clamped to the file's length rather than failing.
        assert_eq!(apply_line_range(content, Some("3-99")).unwrap(), "c\nd");
        assert!(apply_line_range(content, Some("0-2")).is_none());
        assert!(apply_line_range(content, Some("3-1")).is_none());
        assert!(apply_line_range(content, Some("9-10")).is_none());
        // No range means the whole file.
        assert_eq!(apply_line_range(content, None).unwrap(), content);
    }
}
