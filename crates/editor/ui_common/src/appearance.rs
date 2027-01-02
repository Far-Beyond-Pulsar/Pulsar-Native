//! Live editor appearance and shared source typography.

use engine_state::settings::{global_config, ConfigValue, NS_EDITOR};
use gpui::{px, App, FontWeight, Global};
use pulsar_settings::editor::{appearance as keys, code_editor};
use ui::{
    scroll::ScrollbarShow, ColorBlindMode, TabCloseButtons, Theme, ThemeMode, ThemeRegistry,
    ThemeWindowBackground, UiAppearance,
};

fn text(key: &str) -> Option<String> {
    match global_config().get(NS_EDITOR, keys::OWNER, key) {
        Ok(ConfigValue::String(value)) => Some(value),
        _ => None,
    }
}

fn int(key: &str) -> Option<i64> {
    match global_config().get(NS_EDITOR, keys::OWNER, key) {
        Ok(ConfigValue::Int(value)) => Some(value),
        _ => None,
    }
}

/// The color-blind mode a stored value names.
pub fn color_blind_mode(value: &str) -> ColorBlindMode {
    match value {
        "protanopia" => ColorBlindMode::Protanopia,
        "deuteranopia" => ColorBlindMode::Deuteranopia,
        "tritanopia" => ColorBlindMode::Tritanopia,
        "achromatopsia" => ColorBlindMode::Achromatopsia,
        _ => ColorBlindMode::None,
    }
}

/// Resolve the stored theme by name and mode, falling back to the built-in
/// default if the theme was removed or changed modes.
pub fn theme_config(cx: &App, mode: ThemeMode) -> std::rc::Rc<ui::ThemeConfig> {
    let registry = ThemeRegistry::global(cx);
    let key = if mode.is_dark() {
        keys::DARK_THEME
    } else {
        keys::LIGHT_THEME
    };
    if let Some(config) = text(key)
        .as_deref()
        .and_then(|name| registry.themes().get(name))
        .filter(|config| config.mode == mode)
    {
        return config.clone();
    }
    if mode.is_dark() {
        registry.default_dark_theme().clone()
    } else {
        registry.default_light_theme().clone()
    }
}

/// Preserve the theme selected with the former title-bar picker on upgrade.
fn migrate_theme(cx: &App) {
    let theme = Theme::global(cx);
    let mode = theme.mode;
    let key = if mode.is_dark() {
        keys::DARK_THEME
    } else {
        keys::LIGHT_THEME
    };
    if text(key).as_deref() != Some("") || theme.theme_name() == &theme_config(cx, mode).name {
        return;
    }
    if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
        keys::OWNER,
        key,
        theme.theme_name().to_string(),
    ) {
        tracing::warn!(%error, "Could not migrate the previous theme selection");
    }
}

/// Apply settings now and whenever the theme library reloads.
pub fn init(cx: &mut App) {
    migrate_theme(cx);
    apply(cx);
    apply_code_font(cx);
    cx.observe_global::<ThemeRegistry>(|cx| cx.defer(apply))
        .detach();
}

pub fn enabled(key: &str, default: bool) -> bool {
    match global_config().get(NS_EDITOR, keys::OWNER, key) {
        Ok(ConfigValue::Bool(value)) => value,
        _ => default,
    }
}

fn interface_preferences(follow_system_theme: bool) -> UiAppearance {
    UiAppearance {
        follow_system_theme,
        font_weight: match text(keys::FONT_WEIGHT).as_deref() {
            Some("medium") => FontWeight::MEDIUM,
            Some("semibold") => FontWeight::SEMIBOLD,
            _ => FontWeight::NORMAL,
        },
        line_height: match text(keys::LINE_HEIGHT).as_deref() {
            Some("compact") => Some(1.35),
            Some("relaxed") => Some(1.85),
            _ => None,
        },
        reduced_motion: enabled(keys::REDUCED_MOTION, false),
        tooltips: enabled(keys::TOOLTIPS, true),
        tooltip_delay_ms: int(keys::TOOLTIP_DELAY).unwrap_or(250).clamp(0, 2000) as u64,
        tooltip_shortcuts: enabled(keys::TOOLTIP_SHORTCUTS, true),
        scrollbar_thumb_adjustment: match text(keys::SCROLLBAR_THICKNESS).as_deref() {
            Some("thin") => -2.,
            Some("thick") => 2.,
            _ => 0.,
        },
        tab_size: match text(keys::TAB_SIZE).as_deref() {
            Some("compact") => ui::Size::Small,
            Some("large") => ui::Size::Large,
            _ => ui::Size::Medium,
        },
        tab_icons: enabled(keys::TAB_ICONS, true),
        tab_close_buttons: match text(keys::TAB_CLOSE_BUTTONS).as_deref() {
            Some("active") => TabCloseButtons::Active,
            Some("hidden") => TabCloseButtons::Hidden,
            _ => TabCloseButtons::All,
        },
    }
}

/// Apply every appearance setting to the theme (and every open window).
pub fn apply(cx: &mut App) {
    let language = text(keys::INTERFACE_LANGUAGE);
    let language = language.as_deref().unwrap_or("en");
    if &*ui::locale() != language {
        ui::set_locale(language);
    }

    let mode_setting = text(keys::THEME_MODE);
    let mode = match mode_setting.as_deref() {
        Some("system") => cx.window_appearance().into(),
        Some("light") => ThemeMode::Light,
        _ => ThemeMode::Dark,
    };
    let color_blind = color_blind_mode(text(keys::COLOR_BLIND_MODE).as_deref().unwrap_or("none"));
    cx.set_global(interface_preferences(
        mode_setting.as_deref() == Some("system"),
    ));
    let material = match text(keys::WINDOW_MATERIAL).as_deref() {
        Some("opaque") => Some(ThemeWindowBackground::Opaque),
        Some("transparent") => Some(ThemeWindowBackground::Transparent),
        Some("blurred") => Some(ThemeWindowBackground::Blurred),
        _ => None,
    };
    let config = |mode| {
        let mut theme = theme_config(cx, mode);
        if let Some(material) = material {
            std::rc::Rc::make_mut(&mut theme).window_background = Some(material);
        }
        theme
    };
    let light_theme = config(ThemeMode::Light);
    let dark_theme = config(ThemeMode::Dark);
    let system_scrollbars = if cx.should_auto_hide_scrollbars() {
        ScrollbarShow::Scrolling
    } else {
        ScrollbarShow::Hover
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light_theme;
    theme.dark_theme = dark_theme;
    theme.color_blind_mode = color_blind;
    Theme::change(mode, None, cx);

    let theme = Theme::global_mut(cx);
    let family = text(keys::FONT_FAMILY).unwrap_or_default();
    theme.font_family = if family.trim().is_empty() {
        ".SystemUIFont"
    } else {
        family.trim()
    }
    .to_owned()
    .into();
    theme.radius_lg = px(int(keys::RADIUS_LG).unwrap_or(8).clamp(0, 24) as f32);
    theme.tile_grid_size = px(int(keys::TILE_GRID_SIZE).unwrap_or(8).clamp(1, 32) as f32);
    theme.shadow = !matches!(
        global_config().get(NS_EDITOR, keys::OWNER, keys::CONTROL_SHADOWS),
        Ok(ConfigValue::Bool(false))
    );
    if let Some(font_size) = int(keys::FONT_SIZE) {
        theme.font_size = px(font_size.clamp(10, 24) as f32);
    }
    if let Some(radius) = int(keys::RADIUS) {
        theme.radius = px(match radius {
            0 | 4 | 8 => radius as f32,
            _ => 6.0,
        });
    }
    if let Some(scrollbar) = text(keys::SCROLLBAR_SHOW) {
        theme.scrollbar_show = match scrollbar.as_str() {
            "hover" => ScrollbarShow::Hover,
            "always" => ScrollbarShow::Always,
            "system" => system_scrollbars,
            _ => ScrollbarShow::Scrolling,
        };
    }
    cx.refresh_windows();
}

/// Switch between light and dark (a title bar's toggle) and keep the choice
/// for the next start.
pub fn set_theme_mode(mode: ThemeMode, cx: &mut App) {
    let value = if mode.is_dark() { "dark" } else { "light" };
    if let Err(error) =
        engine_state::GlobalSettings::new().set_and_save(keys::OWNER, keys::THEME_MODE, value)
    {
        tracing::warn!(%error, "Could not persist the theme mode");
    }
    apply(cx);
}

/// Typography shared by all open source and diff views.
#[derive(Clone, PartialEq)]
pub struct CodeFont {
    pub family: String,
    pub size: f32,
    pub line_height: f32,
}

impl Global for CodeFont {}

impl Default for CodeFont {
    fn default() -> Self {
        Self {
            family: code_editor::DEFAULT_FONT_FAMILY.to_owned(),
            size: code_editor::DEFAULT_FONT_SIZE as f32,
            line_height: (code_editor::DEFAULT_FONT_SIZE + code_editor::DEFAULT_EXTRA_LINE_SPACING)
                as f32,
        }
    }
}

/// The column the code editor's ruler is after (0 for none), shared by all
/// open views so a change shows at once.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CodeRuler(pub usize);

impl Global for CodeRuler {}

/// Applies the code editor's typography and ruler settings to open views.
pub fn apply_code_font(cx: &mut App) {
    let read = |key| global_config().get(NS_EDITOR, code_editor::OWNER, key).ok();
    let family = match read(code_editor::FONT_FAMILY) {
        Some(ConfigValue::String(value)) if !value.trim().is_empty() => value,
        _ => code_editor::DEFAULT_FONT_FAMILY.to_owned(),
    };
    let integer = |key, default| match read(key) {
        Some(ConfigValue::Int(value)) => value,
        _ => default,
    };
    let size = integer(code_editor::FONT_SIZE, code_editor::DEFAULT_FONT_SIZE).clamp(8, 40);
    let spacing = integer(
        code_editor::EXTRA_LINE_SPACING,
        code_editor::DEFAULT_EXTRA_LINE_SPACING,
    )
    .clamp(0, 24);
    let font = CodeFont {
        family,
        size: size as f32,
        line_height: (size + spacing) as f32,
    };
    if cx.try_global::<CodeFont>() != Some(&font) {
        cx.set_global(font);
    }
    let ruler = CodeRuler(integer(code_editor::RULER, 0).clamp(0, 500) as usize);
    if cx.try_global::<CodeRuler>() != Some(&ruler) {
        cx.set_global(ruler);
    }
}
