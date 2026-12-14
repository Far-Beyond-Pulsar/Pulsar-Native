use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

use super::NS;

pub const OWNER: &str = "ai";
pub const TITLE: &str = "AI";
pub const SYSTEM_PROMPT: &str = "system_prompt";
pub const TEMPERATURE: &str = "temperature";
pub const CONTEXT_MESSAGES: &str = "context_messages";
pub const OUTPUT_TOKENS: &str = "output_tokens";
pub const AUTOMATIC_NEXT_STEPS: &str = "automatic_next_steps";
pub const AUTOMATIC_SUBAGENT_QUEUE: &str = "automatic_subagent_queue";
pub const CHAT_MODEL: &str = "chat_model";
pub const SUGGESTION_MODEL: &str = "suggestion_model";
pub const PROJECT_INSTRUCTIONS: &str = "project_instructions";
pub const ACTIVE_EDITOR_CONTEXT: &str = "active_editor_context";
pub const DEFAULT_TEMPERATURE: f64 = 0.2;
pub const DEFAULT_CONTEXT_MESSAGES: i64 = 24;
pub const DEFAULT_OUTPUT_TOKENS: i64 = 8192;
/// Per-file cap for `@file` expansion, in characters. A whole large file would
/// crowd out the conversation; the excess is truncated with a notice.
pub const FILE_REFERENCE_MAX_CHARS: usize = 12_000;

pub fn register(cfg: &'static ConfigManager) {
    let integer = |label, description, default: i64, min: i64, max: i64| {
        SchemaEntry::new(description, default)
            .label(label)
            .page("Generation")
            .field_type(FieldType::NumberInput {
                min: Some(min as f64),
                max: Some(max as f64),
                step: Some(1.0),
            })
            .validator(Validator::int_range(min, max))
    };
    let schema = NamespaceSchema::new(TITLE, "Manage model connections and how the editor’s AI responds.")
        .setting(CHAT_MODEL, SchemaEntry::new("Selected chat connection and model", ""))
        .setting(SUGGESTION_MODEL, SchemaEntry::new("Selected suggestion connection and model", ""))
        .setting(SYSTEM_PROMPT, SchemaEntry::new("Additional instructions applied to each chat request.", "")
            .label("System prompt").page("Generation")
            .field_type(FieldType::TextInput { placeholder: Some("Add project-independent instructions…".into()), multiline: true }))
        .setting(TEMPERATURE, SchemaEntry::new("Lower values keep replies more predictable.", DEFAULT_TEMPERATURE)
            .label("Temperature").page("Generation")
            .field_type(FieldType::Slider { min: 0.0, max: 2.0, step: 0.05 }))
        .setting(CONTEXT_MESSAGES, integer("Context messages", "How many recent messages to consider when building a request.", DEFAULT_CONTEXT_MESSAGES, 2, 200))
        .setting(OUTPUT_TOKENS, integer("Output tokens", "The maximum number of tokens the model can generate per response.", DEFAULT_OUTPUT_TOKENS, 16, 65_536))
        .setting(AUTOMATIC_NEXT_STEPS, SchemaEntry::new("Generate next-step cards after each completed reply.", true)
            .label("Automatic next steps").page("Suggestions").field_type(FieldType::Checkbox))
        .setting(AUTOMATIC_SUBAGENT_QUEUE, SchemaEntry::new("Process completed subagent results as they arrive. Turn this off to process them from Chat actions.", true)
            .label("Process subagent results automatically").page("Automation").field_type(FieldType::Checkbox))
        .setting(PROJECT_INSTRUCTIONS, SchemaEntry::new("Repository instruction files (AGENTS.md and the like) are read into each chat request so the AI follows the project's own conventions. Comma-separated paths relative to the project root.", "AGENTS.md")
            .label("Project instructions").page("Context")
            .field_type(FieldType::TextInput { placeholder: Some("AGENTS.md".into()), multiline: false }))
        .setting(ACTIVE_EDITOR_CONTEXT, SchemaEntry::new("Tell the AI which file is open and what is selected, so \"this code\" has a referent without the user naming it.", true)
            .label("Include active editor context").page("Context").field_type(FieldType::Checkbox));
    let _ = cfg.register(NS, OWNER, schema);
}
