//! The Memory Explorer's settings (Editor Settings > Memory Explorer): how its
//! Textures view refreshes, how many rows its exported report lists, and how it
//! starts (sorted by what, with which filters on).
//!
//! Applied by `ui_log_viewer` (`utils::texture_view`, `components::panels::memory_explorer`):
//! the refresh period is read on every tick of the view (a number from the
//! settings database once per period, never per frame) and the report's row
//! count when a report is exported, so both apply at once; the sort and the
//! filters are where a new Memory Explorer panel starts.

use pulsar_config::{
    ConfigManager, ConfigValue, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
};

pub const NS: &str = "editor";
pub const OWNER: &str = "memory_explorer";

pub mod keys {
    pub const TEXTURES_REFRESH_MS: &str = "textures_refresh_ms";
    pub const TEXTURES_REPORT_ROWS: &str = "textures_report_rows";
    pub const TEXTURES_SORT: &str = "textures_sort";
    pub const TEXTURES_FILTER_OVER_RESIDENT: &str = "textures_filter_over_resident";
    pub const TEXTURES_FILTER_UPLOADING: &str = "textures_filter_uploading";
    pub const TEXTURES_FILTER_VACATED: &str = "textures_filter_vacated";
}

pub mod defaults {
    /// A snapshot a second while the view is visible.
    pub const TEXTURES_REFRESH_MS: u64 = 1_000;
    /// The textures with the most resident bytes an exported report lists.
    pub const TEXTURES_REPORT_ROWS: u64 = 500;
    /// The column the table starts ordered by: resident bytes, largest first.
    pub const TEXTURES_SORT: &str = "resident";
}

/// The sort columns, as the setting names them.
pub const SORT_COLUMNS: [(&str, &str); 8] = [
    ("Resident bytes", "resident"),
    ("Name", "name"),
    ("Size", "size"),
    ("Format", "format"),
    ("Resident level", "level"),
    ("Native bytes", "native"),
    ("Demanded level", "demanded"),
    ("Demand age", "age"),
];

pub const REFRESH_MS_RANGE: (i64, i64) = (100, 600_000);
/// 0 lists every texture.
pub const REPORT_ROWS_RANGE: (i64, i64) = (0, 10_000_000);

/// The values of the Textures view's settings, typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TexturesView {
    /// Milliseconds between snapshots while the view is visible.
    pub refresh_ms: u64,
    /// Rows the exported report lists; 0 is every texture.
    pub report_rows: u64,
    /// One of [`SORT_COLUMNS`]' values.
    pub sort: String,
    pub filter_over_resident: bool,
    pub filter_uploading: bool,
    pub filter_vacated: bool,
}

impl Default for TexturesView {
    fn default() -> Self {
        Self {
            refresh_ms: defaults::TEXTURES_REFRESH_MS,
            report_rows: defaults::TEXTURES_REPORT_ROWS,
            sort: defaults::TEXTURES_SORT.to_string(),
            filter_over_resident: false,
            filter_uploading: false,
            filter_vacated: false,
        }
    }
}

impl TexturesView {
    /// The settings in `cfg`; a key that is missing, of another type or out of
    /// range is its default or the nearest end of the range.
    pub fn from_config(cfg: &ConfigManager) -> Self {
        let int = |key: &str, default: u64, (min, max): (i64, i64)| match cfg.get(NS, OWNER, key) {
            Ok(ConfigValue::Int(value)) => value.clamp(min, max) as u64,
            _ => default,
        };
        let flag = |key: &str| matches!(cfg.get(NS, OWNER, key), Ok(ConfigValue::Bool(true)));
        let sort = match cfg.get(NS, OWNER, keys::TEXTURES_SORT) {
            Ok(ConfigValue::String(text))
                if SORT_COLUMNS.iter().any(|(_, value)| *value == text) =>
            {
                text
            }
            _ => defaults::TEXTURES_SORT.to_string(),
        };
        Self {
            refresh_ms: int(
                keys::TEXTURES_REFRESH_MS,
                defaults::TEXTURES_REFRESH_MS,
                REFRESH_MS_RANGE,
            ),
            report_rows: int(
                keys::TEXTURES_REPORT_ROWS,
                defaults::TEXTURES_REPORT_ROWS,
                REPORT_ROWS_RANGE,
            ),
            sort,
            filter_over_resident: flag(keys::TEXTURES_FILTER_OVER_RESIDENT),
            filter_uploading: flag(keys::TEXTURES_FILTER_UPLOADING),
            filter_vacated: flag(keys::TEXTURES_FILTER_VACATED),
        }
    }
}

pub fn register(cfg: &'static ConfigManager) {
    let filter = |description: &str, label: &str| {
        SchemaEntry::new(description, false)
            .label(label)
            .page("Textures View")
            .field_type(FieldType::Checkbox)
    };
    let schema = NamespaceSchema::new(
        "Memory Explorer",
        "The Memory Explorer's Textures view: refresh, report and starting order",
    )
    .setting(
        keys::TEXTURES_REFRESH_MS,
        SchemaEntry::new(
            "How often the Textures view takes a new snapshot of the shared textures while it is visible, in ms. Nothing runs while the view is closed or hidden; each snapshot is a short editor task (Tasks window), so a short period lists many",
            defaults::TEXTURES_REFRESH_MS as i64,
        )
        .label("Textures Refresh Period (ms)")
        .page("Textures View")
        .field_type(FieldType::NumberInput {
            min: Some(REFRESH_MS_RANGE.0 as f64),
            max: Some(REFRESH_MS_RANGE.1 as f64),
            step: Some(100.0),
        })
        .validator(Validator::int_range(REFRESH_MS_RANGE.0, REFRESH_MS_RANGE.1)),
    )
    .setting(
        keys::TEXTURES_REPORT_ROWS,
        SchemaEntry::new(
            "How many textures, the ones with the most resident bytes first, the exported memory report lists; the totals always cover every texture (0 = list every texture)",
            defaults::TEXTURES_REPORT_ROWS as i64,
        )
        .label("Textures in the Exported Report")
        .page("Textures View")
        .field_type(FieldType::NumberInput {
            min: Some(REPORT_ROWS_RANGE.0 as f64),
            max: Some(REPORT_ROWS_RANGE.1 as f64),
            step: Some(100.0),
        })
        .validator(Validator::int_range(REPORT_ROWS_RANGE.0, REPORT_ROWS_RANGE.1)),
    )
    .setting(
        keys::TEXTURES_SORT,
        SchemaEntry::new(
            "The column the Textures table is ordered by when a Memory Explorer opens, in that column's own first direction (bytes and ages largest first, names and levels ascending); clicking a column header changes it for the open view",
            defaults::TEXTURES_SORT,
        )
        .label("Textures Sorted By")
        .page("Textures View")
        .field_type(FieldType::Dropdown {
            options: SORT_COLUMNS
                .iter()
                .map(|(label, value)| DropdownOption::new(*label, *value))
                .collect(),
        })
        .validator(Validator::string_one_of(SORT_COLUMNS.iter().map(|(_, value)| *value))),
    )
    .setting(
        keys::TEXTURES_FILTER_OVER_RESIDENT,
        filter(
            "Start with the filter that lists the textures resident finer than any view needs. Filters that are on are or-ed; with none on, every texture is listed",
            "Start Filtered to Over-Resident",
        ),
    )
    .setting(
        keys::TEXTURES_FILTER_UPLOADING,
        filter(
            "Start with the filter that lists the textures with an upload in flight",
            "Start Filtered to Uploading",
        ),
    )
    .setting(
        keys::TEXTURES_FILTER_VACATED,
        filter(
            "Start with the filter that lists the textures that gave their video memory back (materials read their fallback)",
            "Start Filtered to Vacated",
        ),
    );
    let _ = cfg.register(NS, OWNER, schema);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registered() -> &'static ConfigManager {
        let manager: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(manager);
        manager
    }

    fn set(manager: &ConfigManager, key: &str, value: impl Into<ConfigValue>) {
        manager
            .owner_handle(NS, OWNER)
            .expect("registered")
            .set(key, value)
            .unwrap_or_else(|error| panic!("{key}: {error}"));
    }

    #[test]
    fn no_saved_keys_is_what_the_view_always_did() {
        let view = TexturesView::from_config(registered());
        assert_eq!(view, TexturesView::default());
        assert_eq!(
            (view.refresh_ms, view.report_rows, view.sort.as_str()),
            (1_000, 500, "resident")
        );
        assert!(!view.filter_over_resident && !view.filter_uploading && !view.filter_vacated);
        let bare: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert_eq!(TexturesView::from_config(bare), TexturesView::default());
    }

    #[test]
    fn every_key_changes_the_view_and_only_its_field() {
        type Change = (&'static str, ConfigValue, fn(&TexturesView) -> String);
        let cases: Vec<Change> = vec![
            (keys::TEXTURES_REFRESH_MS, 250_i64.into(), |v| {
                v.refresh_ms.to_string()
            }),
            (keys::TEXTURES_REPORT_ROWS, 0_i64.into(), |v| {
                v.report_rows.to_string()
            }),
            (keys::TEXTURES_SORT, "age".into(), |v| v.sort.clone()),
            (keys::TEXTURES_FILTER_OVER_RESIDENT, true.into(), |v| {
                v.filter_over_resident.to_string()
            }),
            (keys::TEXTURES_FILTER_UPLOADING, true.into(), |v| {
                v.filter_uploading.to_string()
            }),
            (keys::TEXTURES_FILTER_VACATED, true.into(), |v| {
                v.filter_vacated.to_string()
            }),
        ];
        let manager = registered();
        let keys_registered: Vec<String> = manager
            .list_settings(NS, OWNER)
            .unwrap()
            .into_iter()
            .map(|info| info.key)
            .collect();
        assert_eq!(
            keys_registered.len(),
            cases.len(),
            "a key with no case reads nothing"
        );
        for (key, value, field) in &cases {
            let manager = registered();
            let before = TexturesView::from_config(manager);
            set(manager, key, value.clone());
            let after = TexturesView::from_config(manager);
            assert_ne!(field(&before), field(&after), "{key} reads nothing");
            for (other, _, other_field) in &cases {
                if other != key {
                    assert_eq!(
                        other_field(&before),
                        other_field(&after),
                        "{key} moved {other}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_stored_value_outside_the_schema_is_clamped_or_ignored() {
        let manager: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        let schema = NamespaceSchema::new("x", "")
            .setting(keys::TEXTURES_REFRESH_MS, SchemaEntry::new("x", 5_i64))
            .setting(keys::TEXTURES_REPORT_ROWS, SchemaEntry::new("x", -3_i64))
            .setting(keys::TEXTURES_SORT, SchemaEntry::new("x", "sideways"));
        manager.register(NS, OWNER, schema).unwrap();
        let view = TexturesView::from_config(manager);
        assert_eq!(view.refresh_ms, 100);
        assert_eq!(view.report_rows, 0);
        assert_eq!(view.sort, "resident", "an unknown column is the default");
        let handle = registered().owner_handle(NS, OWNER).unwrap();
        assert!(handle.set(keys::TEXTURES_REFRESH_MS, 99_i64).is_err());
        assert!(handle.set(keys::TEXTURES_SORT, "sideways").is_err());
        assert!(handle.set(keys::TEXTURES_REPORT_ROWS, -1_i64).is_err());
    }
}
