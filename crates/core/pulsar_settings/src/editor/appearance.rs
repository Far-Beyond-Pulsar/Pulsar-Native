use pulsar_config::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "appearance";

pub const INTERFACE_LANGUAGE: &str = "interface_language";

pub const THEME_MODE: &str = "theme_mode";
pub const COLOR_BLIND_MODE: &str = "color_blind_mode";
pub const LIGHT_THEME: &str = "light_theme";
pub const DARK_THEME: &str = "dark_theme";
pub const FONT_FAMILY: &str = "font_family";
pub const FONT_SIZE: &str = "font_size";
pub const RADIUS: &str = "radius";
pub const SCROLLBAR_SHOW: &str = "scrollbar_show";

pub const RADIUS_LG: &str = "radius_lg";
pub const CONTROL_SHADOWS: &str = "control_shadows";
pub const TILE_GRID_SIZE: &str = "tile_grid_size";

pub const WINDOW_MATERIAL: &str = "window_material";
pub const FONT_WEIGHT: &str = "font_weight";
pub const LINE_HEIGHT: &str = "line_height";
pub const REDUCED_MOTION: &str = "reduced_motion";
pub const TOOLTIPS: &str = "tooltips";
pub const TOOLTIP_DELAY: &str = "tooltip_delay_ms";
pub const TAB_SIZE: &str = "tab_size";
pub const SCROLLBAR_THICKNESS: &str = "scrollbar_thickness";
pub const TOOLTIP_SHORTCUTS: &str = "tooltip_shortcuts";
pub const TAB_ICONS: &str = "tab_icons";
pub const TAB_CLOSE_BUTTONS: &str = "tab_close_buttons";
pub const STATUS_BAR: &str = "status_bar";

fn toggle(label: &str, description: &str, page: &str, default: bool) -> SchemaEntry {
    SchemaEntry::new(description, default)
        .label(label)
        .page(page)
        .field_type(FieldType::Checkbox)
}

fn choice(
    label: &str,
    description: &str,
    page: &str,
    default: &str,
    options: &[(&str, &str)],
) -> SchemaEntry {
    SchemaEntry::new(description, default)
        .label(label)
        .page(page)
        .field_type(FieldType::Dropdown {
            options: options
                .iter()
                .map(|&(label, value)| DropdownOption::new(label, value))
                .collect(),
        })
        .validator(Validator::string_one_of(
            options.iter().map(|&(_, value)| value),
        ))
}

pub(super) fn number(
    label: &str,
    description: &str,
    page: &str,
    default: i64,
    min: i64,
    max: i64,
) -> SchemaEntry {
    SchemaEntry::new(description, default)
        .label(label)
        .page(page)
        .field_type(FieldType::NumberInput {
            min: Some(min as f64),
            max: Some(max as f64),
            step: Some(1.0),
        })
        .validator(Validator::int_range(min, max))
}

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Appearance", "Editor-wide visual and interface preferences")
        .setting(
            INTERFACE_LANGUAGE,
            choice("Interface Language", "Choose the language used by the editor interface", "Language", "en", &[
                ("English", "en"),
                ("简体中文 (Simplified Chinese)", "zh-CN"),
                ("繁體中文 (Traditional Chinese)", "zh-HK"),
                ("Русский (Russian)", "ru"),
                ("Italiano (Italian)", "it"),
                ("Deutsch (German)", "de"),
                ("Polski (Polish)", "pl"),
                ("Português (Portuguese)", "pt-BR"),
                ("Français (French)", "fr"),
                ("Français (Canadian French)", "fr-CA"),
                ("हिन्दी (Hindi)", "hi"),
                ("العربية (Arabic)", "ar"),
                ("日本語 (Japanese)", "ja"),
                ("Español (Spanish)", "es"),
                ("한국어 (Korean)", "ko"),
                ("Українська (Ukrainian)", "uk"),
                ("Lolcat", "lol"),
            ]),
        )
        .setting(
            THEME_MODE,
            SchemaEntry::new("Use light or dark themes, or follow the operating system", "dark")
                .label("Appearance Mode")
                .page("Theme")
                .field_type(FieldType::Dropdown {
                    options: vec![
                        DropdownOption::new("Dark", "dark"),
                        DropdownOption::new("Light", "light"),
                        DropdownOption::new("Follow System", "system"),
                    ],
                })
                .validator(Validator::string_one_of(["dark", "light", "system"])),
        )
        .setting(
            LIGHT_THEME,
            SchemaEntry::new("Theme used in light mode", "")
                .label("Light Theme")
                .page("Theme")
                .field_type(FieldType::TextInput { placeholder: None, multiline: false })
                .validator(Validator::string_max_length(256)),
        )
        .setting(
            DARK_THEME,
            SchemaEntry::new("Theme used in dark mode", "")
                .label("Dark Theme")
                .page("Theme")
                .field_type(FieldType::TextInput { placeholder: None, multiline: false })
                .validator(Validator::string_max_length(256)),
        )
        .setting(
            COLOR_BLIND_MODE,
            SchemaEntry::new(
                "Adjust the editor's colors for a color vision deficiency",
                "none",
            )
            .label("Color-Blind Mode")
            .page("Theme")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("None", "none"),
                    DropdownOption::new("Protanopia (red-blind)", "protanopia"),
                    DropdownOption::new("Deuteranopia (green-blind)", "deuteranopia"),
                    DropdownOption::new("Tritanopia (blue-blind)", "tritanopia"),
                    DropdownOption::new("Achromatopsia (monochrome)", "achromatopsia"),
                ],
            })
            .validator(Validator::string_one_of([
                "none",
                "protanopia",
                "deuteranopia",
                "tritanopia",
                "achromatopsia",
            ])),
        )
        .setting(
            FONT_FAMILY,
            SchemaEntry::new("Installed font family for editor interface text. Leave blank for the system UI font.", "")
                .label("Interface Font Family")
                .page("Typography")
                .field_type(FieldType::TextInput {
                    placeholder: Some("System UI font".to_owned()),
                    multiline: false,
                })
                .validator(Validator::string_max_length(256)),
        )
        .setting(FONT_SIZE, number("Interface Font Size", "Base editor UI size in pixels", "Typography", 14, 10, 24))
        .setting(RADIUS_LG, number("Large Corner Radius", "Corner radius for dialogs and other large surfaces", "Layout", 8, 0, 24))
        .setting(TILE_GRID_SIZE, number("Panel Snap Grid", "Grid spacing in pixels for freely positioned tile panels", "Layout", 8, 1, 32))
        .setting(
            CONTROL_SHADOWS,
            SchemaEntry::new("Show shadows on buttons, inputs, sliders and other controls", true)
                .label("Control Shadows")
                .page("Layout")
                .field_type(FieldType::Checkbox),
        )
        .setting(
            RADIUS,
            SchemaEntry::new("Corner radius", 6_i64)
                .label("Corner Radius")
                .page("Layout")
                .field_type(FieldType::Dropdown {
                    options: [0, 4, 6, 8]
                        .into_iter()
                        .map(|v| DropdownOption::new(format!("{v}px"), v.to_string()))
                        .collect(),
                }),
        )
        .setting(
            SCROLLBAR_SHOW,
            SchemaEntry::new("When scrollbars are visible", "scrolling")
                .label("Scrollbars")
                .page("Layout")
                .field_type(FieldType::Dropdown {
                    options: vec![
                        DropdownOption::new("While scrolling", "scrolling"),
                        DropdownOption::new("On hover", "hover"),
                        DropdownOption::new("Always", "always"),
                        DropdownOption::new("Follow System", "system"),
                    ],
                }),
        )
        .setting(WINDOW_MATERIAL, choice("Window Background Material", "Choose the window compositor treatment where supported", "Windows", "theme", &[
            ("Follow Theme", "theme"), ("Opaque", "opaque"), ("Transparent", "transparent"), ("Blurred", "blurred"),
        ]))
        .setting(FONT_WEIGHT, choice("Interface Font Weight", "Default weight for interface text", "Typography", "regular", &[
            ("Regular", "regular"), ("Medium", "medium"), ("Semibold", "semibold"),
        ]))
        .setting(LINE_HEIGHT, choice("Interface Line Spacing", "Default spacing for interface text that wraps to multiple lines", "Typography", "standard", &[
            ("Compact", "compact"), ("Standard", "standard"), ("Relaxed", "relaxed"),
        ]))
        .setting(REDUCED_MOTION, toggle("Reduce Motion", "Skip transitions in dialogs, drawers and switches", "Accessibility", false))
        .setting(TOOLTIPS, toggle("Hover Tooltips", "Show explanations and shortcuts when hovering over controls", "Accessibility", true))
        .setting(TOOLTIP_DELAY, number("Tooltip Delay", "Milliseconds to wait before showing a hover tooltip", "Accessibility", 250, 0, 2000))
        .setting(TOOLTIP_SHORTCUTS, toggle("Tooltip Shortcut Hints", "Include the keyboard shortcut in tooltips for actions", "Accessibility", true))
        .setting(SCROLLBAR_THICKNESS, choice("Scrollbar Thumb Thickness", "Change the visible thumb thickness while keeping the scrollbar easy to grab", "Layout", "standard", &[
            ("Thin", "thin"), ("Standard", "standard"), ("Thick", "thick"),
        ]))
        .setting(TAB_SIZE, choice("Dock Tab Size", "Change the height and text size of dock tab strips", "Tabs and Status Bar", "standard", &[
            ("Compact", "compact"), ("Standard", "standard"), ("Large", "large"),
        ]))
        .setting(TAB_ICONS, toggle("Dock Tab Icons", "Show editor and panel icons beside dock tab titles", "Tabs and Status Bar", true))
        .setting(TAB_CLOSE_BUTTONS, choice("Dock Tab Close Buttons", "Choose which tabs display a close button", "Tabs and Status Bar", "all", &[
            ("All Tabs", "all"), ("Active Tab", "active"), ("Hidden", "hidden"),
        ]))
        .setting(STATUS_BAR, toggle("Status Bar", "Show the status bar at the bottom of the main window", "Tabs and Status Bar", true));

    let _ = cfg.register(NS, OWNER, schema);
}
