//! The code editor's settings. The code editor plugin receives them in the
//! editor settings snapshot the host hands every editor it creates
//! (`plugin_editor_api::EditorSettingsSnapshot`). The background settings
//! and typography apply live through shared editor appearance state.

use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "code_editor";
pub const FONT_FAMILY: &str = "font_family";
pub const FONT_SIZE: &str = "font_size";
pub const EXTRA_LINE_SPACING: &str = "extra_line_spacing";
/// The column the editor draws a thin line after; 0 for none.
pub const RULER: &str = "ruler";
pub const DEFAULT_FONT_FAMILY: &str = "JetBrains Mono";
pub const DEFAULT_FONT_SIZE: i64 = 14;
pub const DEFAULT_EXTRA_LINE_SPACING: i64 = 6;

pub fn register(cfg: &'static ConfigManager) {
    use super::appearance::number;
    let schema = NamespaceSchema::new("Code Editor", "Source editor display and background")
        .setting(
            FONT_FAMILY,
            SchemaEntry::new("Font for code and diff panes. Monospaced fonts align with the editor’s fixed-width columns.", "")
                .label("Code Font Family")
                .page("Typography")
                .field_type(FieldType::TextInput {
                    placeholder: None,
                    multiline: false,
                })
                .validator(Validator::string_max_length(256)),
        )
        .setting(
            FONT_SIZE,
            number(
                "Code Font Size",
                "Source text size in pixels",
                "Typography",
                DEFAULT_FONT_SIZE,
                8,
                40,
            ),
        )
        .setting(
            EXTRA_LINE_SPACING,
            number(
                "Extra Line Spacing",
                "Additional vertical space per line in pixels",
                "Typography",
                DEFAULT_EXTRA_LINE_SPACING,
                0,
                24,
            ),
        )
        .setting(
            "tab_width",
            SchemaEntry::new(
                "Columns a tab stop spans, and how far one indent level indents",
                4_i64,
            )
            .label("Tab Width")
            .page("Display")
            .field_type(FieldType::NumberInput {
                min: Some(1.0),
                max: Some(16.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(1, 16)),
        )
        .setting(
            "indent_with",
            SchemaEntry::new(
                "What Tab and Enter indent with in a file that has no indented lines yet",
                "spaces",
            )
            .label("Indent With")
            .page("Display")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Spaces", "spaces"),
                    DropdownOption::new("Tabs", "tabs"),
                ],
            })
            .validator(Validator::string_one_of(["spaces", "tabs"])),
        )
        .setting(
            "word_wrap",
            SchemaEntry::new("Wrap long lines at the width of the editor", false)
                .label("Word Wrap")
                .page("Display")
                .field_type(FieldType::Checkbox),
        )
        .setting(
            "auto_close_brackets",
            SchemaEntry::new(
                "Insert the closing bracket or quote as the opening one is typed",
                true,
            )
            .label("Close Brackets and Quotes")
            .page("Display")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            RULER,
            SchemaEntry::new(
                "Draw a thin line after this column; 0 draws none. A project's .editorconfig max_line_length wins.",
                0_i64,
            )
            .label("Ruler Column")
            .page("Display")
            .field_type(FieldType::NumberInput {
                min: Some(0.0),
                max: Some(500.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(0, 500)),
        )
        .setting(
            "format_on_save",
            SchemaEntry::new(
                "Have the language server format a file as you save it",
                false,
            )
            .label("Format on Save")
            .page("Saving")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "trim_trailing_whitespace",
            SchemaEntry::new(
                "Remove spaces at the ends of lines on save, except in Markdown. A project's .editorconfig wins.",
                false,
            )
            .label("Trim Trailing Spaces")
            .page("Saving")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "insert_final_newline",
            SchemaEntry::new(
                "End a file with a new line on save. A project's .editorconfig wins.",
                false,
            )
            .label("Insert Final New Line")
            .page("Saving")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "minimap",
            SchemaEntry::new("Show the source minimap beside the code", true)
                .label("Minimap")
                .page("Display")
                .field_type(FieldType::Checkbox),
        );
    let _ = cfg.register(
        NS,
        OWNER,
        super::editor_background::settings(schema, "Image behind the code and line numbers"),
    );
}
