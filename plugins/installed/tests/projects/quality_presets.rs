//! What the quality preset sets: every setting of the engine and the installed plugins that
//! follows it. `--nocapture` prints the table of the graphics options guide.

use installed_plugins as _;

use crate::common::session::session;

/// The settings of the quality preset, one row of a Markdown table each.
fn rows() -> Vec<String> {
    let mut rows = Vec::new();
    for group in pulsar_settings::project::rendering::groups() {
        for setting in group.settings {
            let Some(follows) = setting
                .follows
                .as_ref()
                .filter(|follows| follows.key == "quality_preset")
            else {
                continue;
            };
            let name = format!("{}.{}", group.key, setting.key);
            let levels: Vec<&str> = follows.values.iter().map(|(level, _)| *level).collect();
            assert_eq!(levels, ["low", "medium", "high", "ultra"], "{name}");
            let values: Vec<String> = follows
                .values
                .iter()
                .map(|(_, value)| {
                    let shown = format!("{value:?}");
                    let inner = shown
                        .split_once('(')
                        .map_or(shown.as_str(), |(_, rest)| rest);
                    inner.trim_end_matches(')').trim_matches('"').to_owned()
                })
                .collect();
            rows.push(format!(
                "| {} | {} | {} |",
                group.title,
                setting.label,
                values.join(" | ")
            ));
        }
    }
    rows
}

#[test]
fn every_setting_of_the_quality_preset_says_what_it_is_at_each_level() {
    let _session = session();
    let rows = rows();
    println!("| Group | Setting | Low | Medium | High | Ultra |\n|---|---|---|---|---|---|");
    for row in &rows {
        println!("{row}");
    }
    assert!(!rows.is_empty());
}
