//! The Memory Explorer's "Textures" view: how the rows are ordered and
//! filtered, and how they are written into the exported report.
//!
//! The data is `helio_textures::texture_report` (one snapshot of every GPU
//! texture the scenes share). Everything here is plain functions over it, so
//! the view can run them in an editor task off the UI thread and the tests
//! need no window or GPU.

use crate::utils::memory_report::fmt_bytes;
use helio_textures::texture_groups::Override;
use helio_textures::texture_report::{ReportUse, TextureRow, TextureSnapshot};
use helio_textures::texture_tiles::TileStats;
use pulsar_settings::editor::memory_explorer::TexturesView;
use std::cmp::Ordering;
use std::fmt::Write as _;

/// Rows an exported report lists when the setting is untouched (the largest by
/// resident bytes); the totals always cover every texture.
#[cfg(test)]
pub const REPORT_ROWS: usize =
    pulsar_settings::editor::memory_explorer::defaults::TEXTURES_REPORT_ROWS as usize;

/// The Textures view's settings (`editor.memory_explorer`), read from the
/// settings database: once a refresh period, once an export, once a panel opens.
pub fn settings() -> TexturesView {
    TexturesView::from_config(engine_state::settings::global_config())
}

/// Rows the exported report lists: `editor.memory_explorer.textures_report_rows`,
/// every texture for 0.
pub fn report_rows() -> usize {
    rows_listed(settings().report_rows)
}

fn rows_listed(setting: u64) -> usize {
    if setting == 0 {
        usize::MAX
    } else {
        usize::try_from(setting).unwrap_or(usize::MAX)
    }
}

/// The refresh period of the view: `editor.memory_explorer.textures_refresh_ms`.
pub fn refresh_period() -> std::time::Duration {
    std::time::Duration::from_millis(settings().refresh_ms)
}

/// The order and the filters a new Memory Explorer starts with.
pub fn start_state(view: &TexturesView) -> (SortSpec, Filter) {
    let key = SortKey::parse(&view.sort).unwrap_or(SortSpec::default().key);
    (
        SortSpec {
            key,
            descending: key.default_descending(),
        },
        Filter {
            over_resident: view.filter_over_resident,
            pending: view.filter_uploading,
            vacated: view.filter_vacated,
        },
    )
}

/// A column the table can be ordered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Format,
    Level,
    Resident,
    Native,
    Demanded,
    Age,
}

impl SortKey {
    /// The column a setting value names (`pulsar_settings::editor::memory_explorer::SORT_COLUMNS`).
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "name" => SortKey::Name,
            "size" => SortKey::Size,
            "format" => SortKey::Format,
            "level" => SortKey::Level,
            "resident" => SortKey::Resident,
            "native" => SortKey::Native,
            "demanded" => SortKey::Demanded,
            "age" => SortKey::Age,
            _ => return None,
        })
    }

    /// Where a first click on the column starts: names and levels ascending,
    /// byte and age columns largest first.
    pub fn default_descending(self) -> bool {
        !matches!(
            self,
            SortKey::Name | SortKey::Format | SortKey::Level | SortKey::Demanded
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub descending: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Resident,
            descending: true,
        }
    }
}

impl SortSpec {
    /// The spec after a click on `key`: the same column flips, another starts
    /// at its own default direction.
    pub fn clicked(self, key: SortKey) -> Self {
        if self.key == key {
            Self {
                key,
                descending: !self.descending,
            }
        } else {
            Self {
                key,
                descending: key.default_descending(),
            }
        }
    }
}

/// Which rows are listed. The conditions that are on are *or*ed (a texture is
/// listed when it meets any of them); with none on, every texture is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Resident finer than anything demands.
    pub over_resident: bool,
    /// An upload is in flight.
    pub pending: bool,
    /// No texels on the device (vacated, so materials read their fallback).
    pub vacated: bool,
}

impl Filter {
    pub fn is_on(self) -> bool {
        self.over_resident || self.pending || self.vacated
    }

    pub fn matches(self, row: &TextureRow) -> bool {
        !self.is_on()
            || (self.over_resident && row.is_over_resident())
            || (self.pending && row.pending.is_some())
            || (self.vacated && row.is_vacated())
    }
}

fn area(row: &TextureRow) -> u64 {
    u64::from(row.native_size.0) * u64::from(row.native_size.1)
}

fn compare(key: SortKey, a: &TextureRow, b: &TextureRow) -> Ordering {
    match key {
        SortKey::Name => a
            .path
            .as_deref()
            .cmp(&b.path.as_deref())
            .then(a.asset.0.cmp(&b.asset.0))
            .then(a.variant.cmp(&b.variant)),
        SortKey::Size => area(a).cmp(&area(b)),
        SortKey::Format => a.format_name().cmp(&b.format_name()),
        SortKey::Level => a
            .first_level
            .unwrap_or(u32::MAX)
            .cmp(&b.first_level.unwrap_or(u32::MAX)),
        SortKey::Resident => a.resident_bytes.cmp(&b.resident_bytes),
        SortKey::Native => a.native_bytes.cmp(&b.native_bytes),
        SortKey::Demanded => a
            .demand
            .map_or(u32::MAX, |d| d.level)
            .cmp(&b.demand.map_or(u32::MAX, |d| d.level)),
        SortKey::Age => a
            .demand
            .map_or(0, |d| d.age_ms)
            .cmp(&b.demand.map_or(0, |d| d.age_ms)),
    }
}

/// The indices of `rows` that pass `filter`, in `sort` order. Ties keep the
/// snapshot's order, so the table does not shuffle between refreshes.
pub fn order(rows: &[TextureRow], sort: SortSpec, filter: Filter) -> Vec<u32> {
    let mut indices: Vec<u32> = (0..rows.len() as u32)
        .filter(|&index| filter.matches(&rows[index as usize]))
        .collect();
    indices.sort_by(|&a, &b| {
        let ordering = compare(sort.key, &rows[a as usize], &rows[b as usize]);
        let ordering = if sort.descending {
            ordering.reverse()
        } else {
            ordering
        };
        ordering.then(a.cmp(&b))
    });
    indices
}

/// Milliseconds as a short age.
pub fn fmt_age_ms(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{:.1} min", ms as f64 / 60_000.0)
    } else if ms >= 1000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{ms} ms")
    }
}

/// `2048×1024`, or a dash for a vacated slot.
pub fn fmt_size(size: (u32, u32)) -> String {
    if size == (0, 0) {
        "-".into()
    } else {
        format!("{}×{}", size.0, size.1)
    }
}

/// The resident level of a texture over its chain, `2 / 12`; `-` vacated.
pub fn fmt_level(row: &TextureRow) -> String {
    match row.first_level {
        Some(level) => format!("{level} / {}", row.total_levels),
        None => "-".into(),
    }
}

/// The demanded level; a level only a prediction asks for (`streaming.texture_demand_prediction`)
/// carries a marker: `2~`.
pub fn fmt_demanded(row: &TextureRow) -> String {
    row.demand.map_or_else(
        || "none".into(),
        |d| {
            if d.predicted {
                format!("{}{PREDICTED_MARK}", d.level)
            } else {
                d.level.to_string()
            }
        },
    )
}

/// Follows a demanded level that is a prediction.
pub const PREDICTED_MARK: char = '~';

pub fn fmt_demand_age(row: &TextureRow) -> String {
    row.demand
        .map_or_else(|| "-".into(), |d| fmt_age_ms(d.age_ms))
}

/// One change to a texture's entry in the project's overrides file; `None`
/// takes the value from the rule or group again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryChange {
    Group(Option<&'static str>),
    MaxSize(Option<u32>),
    MinResident(Option<u32>),
    MipBias(Option<u32>),
    CoarseSize(Option<u32>),
}

impl EntryChange {
    pub fn apply(&self, entry: &mut Override) {
        match *self {
            Self::Group(value) => entry.group = value.map(str::to_string),
            Self::MaxSize(value) => entry.max_size = value,
            Self::MinResident(value) => entry.min_resident_mip_size = value,
            Self::MipBias(value) => entry.mip_bias = value,
            Self::CoarseSize(value) => entry.coarse_size = value,
        }
    }
}

/// The values offered for a number of the entry: inherit, the `usual` ones,
/// and the one the file holds when it is not one of them.
pub fn value_choices(usual: &[u32], current: Option<u32>) -> Vec<Option<u32>> {
    let mut values = usual.to_vec();
    values.extend(current);
    values.sort_unstable();
    values.dedup();
    std::iter::once(None)
        .chain(values.into_iter().map(Some))
        .collect()
}

/// The tiled textures' readout, label and value, for the view and the report. Empty with no tiled
/// texture and no request. The counts since start are sums over the pools.
pub fn tile_summary(tiles: &TileStats) -> Vec<(&'static str, String)> {
    if tiles.textures == 0 && tiles.requests == 0 {
        return Vec::new();
    }
    vec![
        ("Tiled textures", tiles.textures.to_string()),
        (
            "Tile pages used / capacity",
            format!(
                "{} / {} ({} pinned, {})",
                tiles.pages_used,
                tiles.pages_capacity,
                tiles.pages_pinned,
                fmt_bytes(tiles.video_bytes)
            ),
        ),
        (
            "Tiles wanted / reads in flight",
            format!("{} / {}", tiles.tiles_wanted, tiles.reads_in_flight),
        ),
        (
            "Tile requests",
            format!(
                "{} ({} already resident, {} named no tile)",
                tiles.requests, tiles.requests_resident, tiles.requests_ignored
            ),
        ),
        (
            "Tile reads",
            format!(
                "{} ({}), {} failed",
                tiles.tiles_read,
                fmt_bytes(tiles.bytes_read),
                tiles.read_failures
            ),
        ),
        (
            "Tile pages written / replaced",
            format!(
                "{} / {} ({} waits for a page)",
                tiles.pages_written, tiles.pages_replaced, tiles.blocked
            ),
        ),
    ]
}

/// The exported report's textures section.
pub fn render_section(snapshot: &TextureSnapshot, limit: usize) -> String {
    let totals = &snapshot.totals;
    let mut out = String::new();
    let _ = writeln!(out, "## Textures (GPU residency, per texture)");
    let _ = writeln!(out);
    let _ = writeln!(out, "| | |\n|---|---|");
    let _ = writeln!(
        out,
        "| resident / native | {} / {} |",
        fmt_bytes(totals.resident_bytes),
        fmt_bytes(totals.native_bytes)
    );
    let budget = if totals.budget_bytes == 0 {
        "no limit".to_string()
    } else {
        fmt_bytes(totals.budget_bytes)
    };
    let _ = writeln!(out, "| budget | {budget} |");
    let _ = writeln!(out, "| detail bias | {} levels |", totals.bias);
    let _ = writeln!(
        out,
        "| slots in use / capacity | {} / {} ({} stores{}) |",
        totals.slots_in_use,
        totals.slots_capacity,
        totals.stores,
        if totals.stores_skipped > 0 {
            format!(", {} busy and not counted", totals.stores_skipped)
        } else {
            String::new()
        }
    );
    let _ = writeln!(
        out,
        "| textures / vacated / uploading | {} / {} / {} ({} in flight) |",
        totals.textures,
        totals.vacated,
        totals.pending,
        fmt_bytes(totals.pending_bytes)
    );
    let over = snapshot
        .rows
        .iter()
        .filter(|r| r.is_over_resident())
        .count();
    if totals.with_demand == 0 {
        let _ = writeln!(
            out,
            "| demand | not reported (no demanded level or age below) |"
        );
    } else {
        let _ = writeln!(
            out,
            "| demand | {} textures have one; {} are resident finer than demanded |",
            totals.with_demand, over
        );
    }
    for (label, value) in tile_summary(&snapshot.tiles) {
        let _ = writeln!(out, "| {} | {value} |", label.to_lowercase());
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "| resident by use | bytes |\n|---|---:|");
    for usage in ReportUse::ALL {
        let _ = writeln!(
            out,
            "| {} | {} |",
            usage.label(),
            fmt_bytes(totals.resident_by_use[usage.index()])
        );
    }
    let _ = writeln!(out);

    let shown = snapshot.rows.len().min(limit);
    let listed = order(&snapshot.rows, SortSpec::default(), Filter::default());
    let _ = writeln!(
        out,
        "Listing the {shown} textures with the most resident bytes of {} (the totals above cover all \
         of them; the {} not listed hold {}).",
        snapshot.rows.len(),
        snapshot.rows.len() - shown,
        fmt_bytes(
            listed
                .iter()
                .skip(shown)
                .map(|&i| snapshot.rows[i as usize].resident_bytes)
                .sum()
        )
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| texture | use | format | size | level (resident / chain) | resident | native | demanded | age | id @ physical slot |\n|---|---|---|---|---|---:|---:|---:|---:|---:|"
    );
    for &index in listed.iter().take(shown) {
        let row = &snapshot.rows[index as usize];
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            cell(&row.display_name()),
            row.usage.label(),
            row.format_name(),
            fmt_size(row.native_size),
            fmt_level(row),
            fmt_bytes(row.resident_bytes),
            fmt_bytes(row.native_bytes),
            fmt_demanded(row),
            fmt_demand_age(row),
            // The texture's virtual id (what its material rows hold), the physical slot of
            // the bound table it is in now (`-`: none, it gave its video memory back), and
            // how many more stores show it.
            row.id.map_or_else(
                || "-".into(),
                |id| {
                    let physical = row
                        .physical
                        .map_or_else(|| "-".to_string(), |slot| slot.to_string());
                    match row.store_count {
                        0 | 1 => format!("{id} @{physical}"),
                        more => format!("{id} @{physical} (+{})", more - 1),
                    }
                }
            ),
        );
    }
    let _ = writeln!(out);
    out
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use helio_textures::texture_report::{Demanded, PendingUpload, TextureTotals};
    use pulsar_scenedb::AssetId;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn the_settings_choose_the_starting_order_and_filters_and_default_to_what_the_view_did() {
        // No saved keys: resident bytes, largest first, no filter.
        let (sort, filter) = start_state(&TexturesView::default());
        assert_eq!(sort, SortSpec::default());
        assert_eq!(filter, Filter::default());
        assert_eq!(REPORT_ROWS, 500);
        // Every column the setting offers is one the table has, in its own first direction.
        for (_, value) in pulsar_settings::editor::memory_explorer::SORT_COLUMNS {
            let key = SortKey::parse(value).unwrap_or_else(|| panic!("{value}"));
            let view = TexturesView {
                sort: value.to_string(),
                ..TexturesView::default()
            };
            assert_eq!(
                start_state(&view).0,
                SortSpec {
                    key,
                    descending: key.default_descending()
                }
            );
        }
        assert_eq!(SortKey::parse("sideways"), None);
        let view = TexturesView {
            filter_over_resident: true,
            filter_vacated: true,
            ..TexturesView::default()
        };
        let (_, filter) = start_state(&view);
        assert_eq!(
            filter,
            Filter {
                over_resident: true,
                pending: false,
                vacated: true
            }
        );
        assert_eq!(
            (rows_listed(500), rows_listed(0)),
            (500, usize::MAX),
            "0 lists every texture"
        );
    }

    #[test]
    fn the_report_lists_as_many_textures_as_the_setting_says() {
        let rows: Vec<TextureRow> = (0..30)
            .map(|i| row(&format!("t{i:02}.png"), Some(0), i + 1, None))
            .collect();
        let snapshot = snapshot_of(rows);
        let listed = |section: &str| {
            section
                .lines()
                .filter(|l| l.starts_with("| t") && l.contains(".png"))
                .count()
        };
        assert_eq!(listed(&render_section(&snapshot, rows_listed(500))), 30);
        assert_eq!(listed(&render_section(&snapshot, rows_listed(10))), 10);
        assert_eq!(
            listed(&render_section(&snapshot, rows_listed(0))),
            30,
            "0: every texture"
        );
        assert_eq!(listed(&render_section(&snapshot, rows_listed(1))), 1);
    }

    fn row(
        name: &str,
        level: Option<u32>,
        resident_mb: u64,
        demand: Option<(u32, u64)>,
    ) -> TextureRow {
        TextureRow {
            asset: AssetId(name.len() as u128),
            path: Some(name.into()),
            variant: 0,
            usage: ReportUse::Color,
            format: Some(wgpu::TextureFormat::Bc7RgbaUnormSrgb),
            bc7: true,
            size_drop: 0,
            native_size: (1024, 1024),
            total_levels: 11,
            first_level: level,
            native_bytes: resident_mb * MB * 4,
            resident_bytes: resident_mb * MB,
            pending: None,
            id: Some(3),
            physical: Some(3),
            store_count: 1,
            device: 0,
            demand: demand.map(|(level, age_ms)| Demanded {
                level,
                age_ms,
                predicted: false,
            }),
        }
    }

    fn names(rows: &[TextureRow], order: &[u32]) -> Vec<String> {
        order
            .iter()
            .map(|&i| rows[i as usize].path.as_deref().unwrap_or("").to_string())
            .collect()
    }

    fn sample() -> Vec<TextureRow> {
        let mut pending = row("d.png", Some(2), 2, None);
        pending.pending = Some(PendingUpload {
            first_level: 0,
            bytes: 8 * MB,
        });
        vec![
            row("a.png", Some(0), 16, Some((3, 9000))),
            row("b.png", Some(2), 4, Some((2, 100))),
            row("c.png", None, 0, None),
            pending,
        ]
    }

    #[test]
    fn the_default_order_is_largest_resident_first_and_ties_keep_the_snapshot_order() {
        let rows = sample();
        let ordered = order(&rows, SortSpec::default(), Filter::default());
        assert_eq!(names(&rows, &ordered), ["a.png", "b.png", "d.png", "c.png"]);
        let mut same = sample();
        for row in &mut same {
            row.resident_bytes = 5;
        }
        let ordered = order(&same, SortSpec::default(), Filter::default());
        assert_eq!(ordered, [0, 1, 2, 3], "equal keys keep their order");
    }

    #[test]
    fn every_column_sorts_both_ways() {
        let rows = sample();
        let by = |key, descending| {
            names(
                &rows,
                &order(&rows, SortSpec { key, descending }, Filter::default()),
            )
        };
        assert_eq!(
            by(SortKey::Name, false),
            ["a.png", "b.png", "c.png", "d.png"]
        );
        assert_eq!(
            by(SortKey::Name, true),
            ["d.png", "c.png", "b.png", "a.png"]
        );
        assert_eq!(
            by(SortKey::Level, false),
            ["a.png", "b.png", "d.png", "c.png"],
            "vacated sorts as the coarsest"
        );
        assert_eq!(by(SortKey::Native, true)[0], "a.png");
        assert_eq!(by(SortKey::Native, false)[0], "c.png");
        assert_eq!(
            by(SortKey::Demanded, false),
            ["b.png", "a.png", "c.png", "d.png"],
            "no demand sorts last ascending"
        );
        assert_eq!(by(SortKey::Age, true)[0], "a.png");
        assert_eq!(by(SortKey::Size, true).len(), 4);
        assert_eq!(by(SortKey::Format, false).len(), 4);
    }

    #[test]
    fn clicking_a_column_starts_at_its_direction_and_a_second_click_flips_it() {
        let spec = SortSpec::default();
        let name = spec.clicked(SortKey::Name);
        assert_eq!((name.key, name.descending), (SortKey::Name, false));
        assert!(name.clicked(SortKey::Name).descending);
        let native = name.clicked(SortKey::Native);
        assert!(native.descending, "bytes start largest first");
    }

    #[test]
    fn filters_or_together_and_none_lists_everything() {
        let rows = sample();
        let list = |filter| names(&rows, &order(&rows, SortSpec::default(), filter));
        assert_eq!(list(Filter::default()).len(), 4);
        assert_eq!(
            list(Filter {
                over_resident: true,
                ..Filter::default()
            }),
            ["a.png"],
            "a.png holds level 0 for a demand of 3; b.png holds what is demanded"
        );
        assert_eq!(
            list(Filter {
                pending: true,
                ..Filter::default()
            }),
            ["d.png"]
        );
        assert_eq!(
            list(Filter {
                vacated: true,
                ..Filter::default()
            }),
            ["c.png"]
        );
        assert_eq!(
            list(Filter {
                pending: true,
                vacated: true,
                over_resident: false
            }),
            ["d.png", "c.png"]
        );
    }

    #[test]
    fn ten_thousand_rows_sort_and_filter_in_a_few_milliseconds() {
        let rows: Vec<TextureRow> = (0..10_000u64)
            .map(|i| {
                let mut r = row(&format!("tex_{i}.png"), Some((i % 7) as u32), i % 64, None);
                r.asset = AssetId(i as u128);
                r
            })
            .collect();
        let start = std::time::Instant::now();
        let ordered = order(&rows, SortSpec::default(), Filter::default());
        let by_name = order(
            &rows,
            SortSpec {
                key: SortKey::Name,
                descending: false,
            },
            Filter::default(),
        );
        let elapsed = start.elapsed();
        assert_eq!(ordered.len(), 10_000);
        assert_eq!(by_name.len(), 10_000);
        // Not a benchmark (debug builds are slow): a bound that only a
        // quadratic or allocating-per-compare sort would break.
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "two sorts of 10 000 rows took {elapsed:?}"
        );
        eprintln!("two sorts of 10 000 rows: {elapsed:?}");
    }

    fn snapshot_of(rows: Vec<TextureRow>) -> TextureSnapshot {
        let mut totals = TextureTotals {
            textures: rows.len(),
            budget_bytes: 3072 * MB,
            bias: 1,
            slots_in_use: 4,
            slots_capacity: 16,
            stores: 1,
            ..TextureTotals::default()
        };
        for row in &rows {
            totals.resident_bytes += row.resident_bytes;
            totals.native_bytes += row.native_bytes;
            totals.resident_by_use[row.usage.index()] += row.resident_bytes;
            totals.with_demand += usize::from(row.demand.is_some());
        }
        TextureSnapshot {
            rows,
            totals,
            ..TextureSnapshot::default()
        }
    }

    #[test]
    fn the_report_section_has_the_tile_readouts_only_with_tiled_textures() {
        let mut snapshot = snapshot_of(sample());
        assert!(!render_section(&snapshot, REPORT_ROWS).contains("| tiled textures |"));
        snapshot.tiles = TileStats {
            textures: 2,
            pages_used: 7,
            pages_capacity: 56,
            pages_pinned: 2,
            requests: 40,
            requests_resident: 30,
            tiles_read: 9,
            ..TileStats::default()
        };
        let section = render_section(&snapshot, REPORT_ROWS);
        for expected in [
            "| tiled textures | 2 |",
            "| tile pages used / capacity | 7 / 56 (2 pinned, ",
            "| tile requests | 40 (30 already resident, 0 named no tile) |",
            "| tile reads | 9 (",
        ] {
            assert!(section.contains(expected), "{expected}: {section}");
        }
    }

    #[test]
    fn the_report_section_has_the_summary_the_by_use_split_and_the_rows() {
        let section = render_section(&snapshot_of(sample()), REPORT_ROWS);
        for expected in [
            "## Textures (GPU residency, per texture)",
            "| budget | 3.00 GiB |",
            "| detail bias | 1 levels |",
            "| slots in use / capacity | 4 / 16 (1 stores) |",
            "| color | 22.0 MiB |",
            "| a.png | color | BC7 sRGB | 1024×1024 | 0 / 11 | 16.0 MiB | 64.0 MiB | 3 | 9.0 s | 3 @3 |",
            "1 are resident finer than demanded",
        ] {
            assert!(
                section.contains(expected),
                "missing {expected:?}\n{section}"
            );
        }
        assert!(
            section.contains("Listing the 4 textures"),
            "says how many rows: {section}"
        );
    }

    #[test]
    fn a_long_list_is_capped_and_the_cap_and_the_remainder_are_stated() {
        let rows: Vec<TextureRow> = (0..30u64)
            .map(|i| {
                let mut r = row(&format!("t{i}.png"), Some(0), i + 1, None);
                r.asset = AssetId(u128::from(i));
                r
            })
            .collect();
        let section = render_section(&snapshot_of(rows), 10);
        assert!(
            section.contains("Listing the 10 textures with the most resident bytes of 30"),
            "{section}"
        );
        assert!(section.contains("the 20 not listed hold"), "{section}");
        assert!(section.contains("| t29.png |"), "the largest is listed");
        assert!(!section.contains("| t0.png |"), "the smallest is not");
        let listed = section
            .lines()
            .filter(|l| l.starts_with("| t") && l.contains(".png |"))
            .count();
        assert_eq!(listed, 10);
    }

    #[test]
    fn a_pipe_in_a_path_cannot_break_a_row_and_no_demand_is_said_so() {
        let mut odd = row("a|b.png", Some(0), 1, None);
        odd.asset = AssetId(77);
        let section = render_section(&snapshot_of(vec![odd]), REPORT_ROWS);
        assert!(section.contains("a\\|b.png"));
        assert!(section.contains("| demand | not reported"));
        assert!(section.contains("| none | - |"), "{section}");
    }

    #[test]
    fn a_change_sets_one_value_of_an_entry_and_the_choices_keep_the_files_own() {
        let mut entry = Override {
            max_size: Some(1000),
            ..Override::default()
        };
        EntryChange::MipBias(Some(2)).apply(&mut entry);
        EntryChange::Group(Some("normal")).apply(&mut entry);
        assert_eq!(
            (entry.max_size, entry.mip_bias, entry.group.as_deref()),
            (Some(1000), Some(2), Some("normal"))
        );
        EntryChange::MaxSize(None).apply(&mut entry);
        assert_eq!(entry.max_size, None);
        assert_eq!(
            value_choices(&[0, 512, 2048], Some(1000)),
            [None, Some(0), Some(512), Some(1000), Some(2048)]
        );
        assert_eq!(value_choices(&[0, 1], Some(1)), [None, Some(0), Some(1)]);
    }

    #[test]
    fn small_formatters() {
        assert_eq!(fmt_age_ms(250), "250 ms");
        assert_eq!(fmt_age_ms(1500), "1.5 s");
        assert_eq!(fmt_age_ms(120_000), "2.0 min");
        assert_eq!(fmt_size((0, 0)), "-");
        assert_eq!(fmt_size((256, 128)), "256×128");
    }
}
